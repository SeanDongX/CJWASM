// w95b: 元组分量调用返回聚合的递归溢出（NF15）+ 同类多委派 init 默认实参独立求值（NF16）
func vals(): Array<Int64> { [11, 22, 33] }
func mkpair(a: Int64, b: String): (Int64, String) { (a * 2, b + "!") }

class C {
  var n: Int64
  var tag: String
  init(xs: Array<Int64>, n!: Int64 = xs.size, tag!: String = "n${xs.size}") {
    this.n = n
    this.tag = tag
  }
  init() { this([10, 20]) }
  init(s: String) { this([1, 2, 3], tag: s) }
}

main() {
  let t = (vals(), "a")
  println("${t[0].size} ${t[0][2]} ${t[1]}")
  let u = ([vals()[0], 5], mkpair(2, "y"))
  println("${u[0][0]} ${u[0][1]} ${u[1][0]} ${u[1][1]}")
  let h = { x: Int64 => (x + 1, x * 2) }
  let v = (h(5), 7)
  println("${v[0][0]} ${v[0][1]} ${v[1]}")
  let a = C()
  println("${a.n} ${a.tag}")
  let b = C("z")
  println("${b.n} ${b.tag}")
  println("${a.n + b.n + t[0].size}")
}
// 预期输出: 8
