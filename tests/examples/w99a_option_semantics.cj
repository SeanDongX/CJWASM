// w99a: Option<函数类型> 可空指针 / ?. 可选链方法 / ?? 右侧 Option 结果保持 Option 回归
func inc(x: Int64): Int64 { return x + 1 }
func dec(x: Int64): Int64 { return x - 1 }

class Box {
  var n: Int64
  let s: String
  init(n: Int64, s: String) {
    this.n = n
    this.s = s
  }
  func score(k: Int64): Int64 { this.n * k + this.s.size }
}

main() {
  // Option<函数类型>：糖形态 ?(T)->R 与显式 Option<(T)->R>
  let a: ?(Int64) -> Int64 = Some(inc)
  let b: ?(Int64) -> Int64 = None
  println(a.isSome())
  println((a ?? dec)(10))
  println((b ?? dec)(10))
  println(a?(10) ?? -1)
  let c: Option<(Int64) -> Int64> = Some(inc)
  let d: Option<(Int64) -> Int64> = None
  println(c.isSome())
  println((c ?? dec)(10))
  println(d?(10) ?? -1)
  println(c?(10) ?? -1)

  // ?. 可选链方法调用：Some -> Some(结果)，None -> None
  let sb: Option<Box> = Some(Box(4, "abcd"))
  let ob: Option<Box> = None
  println(sb?.score(2))
  println(ob?.score(2))
  println(sb?.score(2) ?? -7)
  println((sb?.score(2)).isSome())

  // ?? 右侧为 Option：结果保持 Option；异构 RHS 接受
  let n1: Option<Int64> = None
  let n2: Option<Int64> = Some(1)
  println(n1 ?? n2)
  println(n2 ?? n1)
  let hs: Option<String> = Some("x")
  println(n1 ?? hs)
}
// 预期输出: Some(x)
