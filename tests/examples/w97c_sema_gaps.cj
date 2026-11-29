// w97c: NS11-NS15 收口后的合法形态回归（subsetOf / catch 异常子类 / 静态字段 / extend 实现接口）
import std.collection.*

interface Greet {
  func greet(): String
}

struct Person {
  let name: String
  init(name: String) {
    this.name = name
  }
}

extend Person <: Greet {
  func greet(): String {
    return "hi:" + name
  }
}

class Counter {
  static let base: Int64 = 10
  static let double: Int64 = base * 2
}

main() {
  var score = 0

  // NS11：HashSet.subsetOf 是 cjc 1.0.5 的真名（isSubsetOf 已拒绝）。
  let s = HashSet<String>(["a", "b"])
  let t = HashSet<String>(["a", "b", "c"])
  if (s.subsetOf(t)) { score = score + 1 }
  if (!t.subsetOf(s)) { score = score + 1 }

  // NS13：catch 参数为 Exception 子类合法。
  try {
    throw Exception("boom")
  } catch (e: Exception) {
    score = score + 1
  }

  // NS14：静态字段初始化式引用其它静态字段合法。
  if (Counter.double == 20) { score = score + 1 }

  // NS15：extend 追加接口并在同一 extend 中提供实现。
  let p = Person("x")
  if (p.greet() == "hi:x") { score = score + 1 }

  println(score)
}
// 预期输出: 5
