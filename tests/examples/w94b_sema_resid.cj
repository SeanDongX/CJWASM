// w94b 回归：sema NS6-NS9 合法侧（同元素数组/可 Hashable 容器键/满足的泛型约束/有限泛型递归）
import std.collection.*

class NC {
  let v: Int64
  init(v: Int64) { this.v = v }
}

open class Base {
  init() {}
}

class Derived <: Base {
  init() {}
}

func cmpMax<T>(a: T, b: T): T where T <: Comparable<T> {
  if (a <= b) { return b }
  return a
}

func spin<T>(x: T, n: Int64): Int64 {
  if (n <= 0) { return 0 }
  return spin<T>(x, n - 1)
}

main() {
  let a: Array<Int64> = [1, 2, 3]
  let b: Array<Int64> = a
  println("arr ${b.size}")

  let m = HashMap<Int64, Int64>()
  m[1] = 10
  let keys = HashSet<String>()
  keys.add("k")
  let nested = HashMap<String, ArrayList<Int64>>()
  nested["a"] = ArrayList<Int64>([1, 2])
  println("map ${m.size} set ${keys.size} nested ${nested.size}")

  println("max ${cmpMax(1, 2)} ${cmpMax("ab", "cd")}")
  println("spin ${spin<Int64>(0, 5)}")

  let bs: Array<Base> = [Derived()]
  let nc = NC(7)
  println(bs.size + nc.v)
}
// 预期输出: 8
