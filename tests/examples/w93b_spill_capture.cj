// w93b 回归：数组元组分量跨调用 spill(NF12) + match 臂绑定闭包捕获(NF11)
enum S {
  | SNum
  | SObj(Array<(String, S)>)
}

func objlike(): S {
  SObj([("y", SNum)])
}

// NF12：读取枚举载荷数组每个元素的第 1 分量名长度之和。
// 数组元素是 (String, S) 元组，其中第 2 分量是返回带数组载荷枚举的调用；
// 若元组分量未先 spill，调用会复用 scratch 覆盖元组指针，第 1 分量（String）
// 被清空，keylen 会少计。
func keylen(s: S): Int64 {
  match (s) {
    case SObj(fs) =>
      var t = 0
      var i = 0
      while (i < fs.size) {
        t = t + fs[i][0].size
        i = i + 1
      }
      t
    case SNum => 0
  }
}

enum E {
  | A(Int64)
  | B(Int64, Int64)
}

func callit(f: () -> Int64): Int64 {
  f()
}

main(): Int64 {
  // NF12
  let c = SObj([("y", objlike()), ("z", SNum)])
  let n12 = keylen(c)
  println("nf12=${n12}")
  // NF11：闭包捕获 match 臂绑定（A(x) => { => x * 10 }）
  var n11 = 0
  let es = [E.A(7)]
  for (e in es) {
    match (e) {
      case A(x) => n11 = callit({ => x * 10 })
      case B(p, q) => n11 = callit({ => p + q })
    }
  }
  println("nf11=${n11}")
  return n12 + n11
}
// 预期输出: 72
