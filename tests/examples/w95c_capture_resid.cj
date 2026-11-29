// w95c 回归：Or 模式臂内的 λ（NF17）+ while-let 绑定被闭包捕获/32 位载荷对齐（NF18）
import std.collection.*

enum E {
  | A
  | B
  | C(Int64)
}

main(): Int64 {
  // NF17a：Or 臂内直接调用 λ（每次 match 只应生成一个合成 λ，而非每子模式一个）
  var s17 = 0
  let es = [E.A, E.B]
  for (e in es) {
    match (e) {
      case A | B =>
        let f = { => 1 }
        s17 = s17 + f()
      case C(_) => s17 = s17 + 0
    }
  }
  // NF17b：Or 臂内存储 λ（与带绑定臂共存）
  var fs = ArrayList<() -> Int64>()
  for (e in es) {
    match (e) {
      case A | B => fs.add({ => 2 })
      case C(x) => fs.add({ => x })
    }
  }
  var t17 = 0
  for (f in fs) {
    t17 = t17 + f()
  }
  // NF18a：while-let 载荷绑定被闭包捕获（载荷为 Int64，8 字节对齐）
  var n = 2
  var fs2 = ArrayList<() -> Int64>()
  while (let Some(v) <- Some<Int64>(n)) {
    fs2.add({ => v })
    n = n - 1
    if (n <= 0) {
      break
    }
  }
  var t18 = 0
  for (f in fs2) {
    t18 = t18 + f()
  }
  // NF18b：while-let 内 match 绑定被闭包捕获（载荷为枚举指针，4 字节对齐；
  // 此前载荷读取恒按 8 字节对齐生成非法 wasm）
  var m = 2
  var fs3 = ArrayList<() -> Int64>()
  while (let Some(e) <- Some<E>(E.C(m))) {
    match (e) {
      case C(x) => fs3.add({ => x })
      case _ => fs3.add({ => 0 })
    }
    m = m - 1
    if (m <= 0) {
      break
    }
  }
  var t18b = 0
  for (f in fs3) {
    t18b = t18b + f()
  }
  let total = s17 + t17 + t18 + t18b
  println("nf17a=${s17} nf17b=${t17} nf18a=${t18} nf18b=${t18b} total=${total}")
  return total
}
// 预期输出: 12
