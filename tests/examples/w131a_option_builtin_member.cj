// w131a: Option 载荷内建成员的运行值——Some 按载荷计算 size/toString，None 短路为 None
// （修复前 cjwasm 把 Option 箱当 String/Array/标量读取，运行值退化；cjc/cjwasm 逐字节一致）。
main() {
    let s: Option<String> = Some("abcd")
    println(s?.size)
    let a: Option<Array<Int64>> = Some([1, 2, 3])
    println(a?.size)
    let n: Option<Int64> = Some(42)
    println(n?.toString())
    let ns: Option<String> = None
    println(ns?.size)
    let nn: Option<Int64> = None
    println(nn?.toString())
}
// 预期输出: None
