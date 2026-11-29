// w94a: HashMap/HashSet 用户键收尾回归（Option<值类型> 键、keys/values 插入序、removeIf、HashSet 插入序）
import std.collection.*

enum Color <: Hashable & Equatable<Color> {
  | Red
  | Green(Int64)
  public func hashCode(): Int64 {
    match (this) {
      case Red => 7
      case Green(x) => x
    }
  }
  public operator func ==(o: Color): Bool {
    match ((this, o)) {
      case (Red, Red) => true
      case (Green(a), Green(b)) => a == b
      case _ => false
    }
  }
}

struct Pt <: Hashable & Equatable<Pt> {
  let x: Int64
  init(x: Int64) { this.x = x }
  public func hashCode(): Int64 { return x * 31 }
  public operator func ==(o: Pt): Bool { return x == o.x }
  public operator func !=(o: Pt): Bool { return !(this == o) }
}

main() {
  let m = HashMap<Option<Int32>, Int64>()
  m[Some(5)] = 50
  m[Some(9)] = 90
  m[None] = 1
  println("opt-int ${m.get(Some(5)) ?? -1} ${m.get(Some(9)) ?? -1} ${m.get(None) ?? -1} ${m.contains(Some(6))}")

  let fm = HashMap<Option<Float64>, Int64>()
  fm[Some(1.5)] = 15
  fm[None] = 0
  println("opt-f64 ${fm.get(Some(1.5)) ?? -1} ${fm.get(None) ?? -1}")

  let sm = HashMap<Option<Pt>, Int64>()
  sm[Some(Pt(3))] = 30
  println("opt-struct ${sm.get(Some(Pt(3))) ?? -1}")

  let em = HashMap<Option<Color>, Int64>()
  em[Some(Red)] = 1
  em[Some(Green(7))] = 2
  em[None] = 4
  print("opt-enum:")
  for (k in em.keys()) {
    match (k) {
      case Some(Red) => print(" R")
      case Some(Green(x)) => print(" G${x}")
      case None => print(" N")
    }
  }
  println("")

  let um = HashMap<Pt, Int64>()
  um[Pt(5)] = 50
  um[Pt(1)] = 10
  um[Pt(3)] = 30
  um[Pt(2)] = 20
  print("order:")
  for (k in um.keys()) { print(" ${k.x}") }
  print(" |")
  for (v in um.values()) { print(" ${v}") }
  println("")

  um.removeIf({ k: Pt, v: Int64 => v >= 30 })
  print("after-rif:")
  for (k in um.keys()) { print(" ${k.x}") }
  println("")

  let os = HashSet<Option<Color>>([Some(Red), None, Some(Green(7))])
  print("set:")
  for (k in os) {
    match (k) {
      case Some(Red) => print(" R")
      case Some(Green(x)) => print(" G${x}")
      case None => print(" N")
    }
  }
  println("")
  // 末尾数值行供 system_test 的 “// 预期输出: <value>” 数值比对。
  println(um.size)
}
// 预期输出: 2
