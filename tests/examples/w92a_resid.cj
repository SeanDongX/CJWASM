// w92a 残留三项回归：
//  1) 枚举键 HashMap 的 (k,v) 迭代（用户 hashCode/== 键：contains/get_struct 路径）；
//  2) 多级默认构造链（每层均有字段默认值）上祖先 init 体的 static var 自增；
//  3) 值消费位置的可选调用 f?(args) 返回 Option<R>（None 不抛异常）。
import std.collection.*

enum Key <: Hashable & Equatable<Key> {
  | A(Int64)
  | B(Int64, Int64)
  | C
  public func hashCode(): Int64 {
    match (this) {
      case A(x) => x * 31 + 1
      case B(x, y) => x * 131 + y * 7 + 2
      case C => 999
    }
  }
  public operator func ==(other: Key): Bool {
    match ((this, other)) {
      case (A(x), A(y)) => x == y
      case (B(x1, y1), B(x2, y2)) => x1 == x2 && y1 == y2
      case (C, C) => true
      case _ => false
    }
  }
}

abstract class Base {
  static var counter = 0
  var baseField = 1
  init() {
    Base.counter = Base.counter + 1
  }
}

open class Mid <: Base {
  var midField = 2
}

class Leaf <: Mid {
  var leafField = 3
}

func add1(x: Int64): Int64 {
  return x + 1
}

main() {
  var m = HashMap<Key, Int64>()
  m[A(1)] = 10
  m[B(2, 3)] = 20
  m[C] = 30
  m[A(4)] = 40
  var ks = ArrayList<Int64>()
  for ((k, v) in m) {
    ks.add(k.hashCode())
  }
  ks.sort()
  var h = 0
  for (x in ks) {
    h = h * 17 + x
  }
  println("checksum ${h}")

  let l = Leaf()
  println("fields ${l.baseField} ${l.midField} ${l.leafField}")
  println("counter ${Base.counter}")
  let l2 = Leaf()
  println("counter2 ${Base.counter}")

  var f: ?(Int64) -> Int64 = Some(add1)
  var g: ?(Int64) -> Int64 = None
  println("some ${f?(10)}")
  println("none ${g?(10)}")
  g?(10)
  println("after")
  println("coalesce ${f?(10) ?? -1} ${g?(10) ?? -1}")
  println("${g?(10) ?? -1}")
}
// 预期输出: -1
