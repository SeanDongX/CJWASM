// w91b: 枚举/Option 载荷族回归——Option<函数> 可空指针表示（isSome/isNone/
// 空指针可选调用 ??）、(enum,enum) 元组模式双载荷变体绑定、泛型枚举实现接口。
func add1(x: Int64): Int64 { x + 1 }
func mul3(x: Int64): Int64 { x * 3 }

class Box {
  var fnOpt: ?(Int64) -> Int64 = add1
  var noneOpt: ?(Int64) -> Int64 = None
  var fromSome: ?(Int64) -> Int64 = Some(mul3)
}

func pick(flag: Bool): ?(Int64) -> Int64 {
  if (flag) { add1 } else { None }
}

enum Key {
  | A(Int64)
  | B(Int64, Int64)
}

func eqB(a: Key, b: Key): Bool {
  match ((a, b)) {
    case (B(x1, y1), B(x2, y2)) => x1 == x2 && y1 == y2
    case _ => false
  }
}

interface Describe {
  func describe(): String
}

enum Wrap<T> <: Describe {
  | Empty
  | Full(T)
  public func describe(): String {
    match (this) {
      case Empty => "empty"
      case Full(_) => "full"
    }
  }
}

main() {
  // Option<函数> 指针表示
  let a: ?(Int64) -> Int64 = Some(add1)
  let b: ?(Int64) -> Int64 = None
  println(a.isSome())
  println(a.isNone())
  println(b.isSome())
  println(b.isNone())
  // 空指针可选调用 → ?? 右侧；Some → 调用结果
  println(b?(10) ?? -1)
  println(a?(10) ?? -1)
  // 字段默认值（直接函数/Some/None）与分支返回 None
  let bx = Box()
  println(bx.fnOpt?(10) ?? -1)
  println(bx.noneOpt?(10) ?? -1)
  println(bx.fromSome?(10) ?? -1)
  println(pick(true)?(5) ?? -1)
  println(pick(false)?(5) ?? -1)
  // (enum,enum) 元组模式双载荷绑定
  println(eqB(B(9, 9), B(2, 3)))
  println(eqB(B(2, 3), B(2, 3)))
  // 泛型枚举实现接口
  let d: Describe = Wrap<Int64>.Empty
  println(d.describe())
  let e: Describe = Wrap<Int64>.Full(1)
  println(e.describe())
}
// 预期输出: full
