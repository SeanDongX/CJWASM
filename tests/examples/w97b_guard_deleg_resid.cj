// w97b 回归：match 字面量臂 guard（含 `|` 展开）+ this()/super() 委派转发默认实参
enum E {
  | A
  | B
  | C(Int64)
}

func classify(e: E, thr: Int64): String {
  match (e) {
    case A | B where thr > 0 => "ab+"
    case A | B => "ab"
    case C(x) =>
      match (x) {
        case 0 | 2 where x < 1 => "z0"
        case 0 | 2 => "z2"
        case _ => "z3"
      }
  }
}

open class Base {
  let n: Int64
  init(n!: Int64 = 10) { this.n = n }
  public open func show(): String { "Base(${this.n})" }
}

open class Mid <: Base {
  let m: Int64
  init(m!: Int64 = 20) {
    this(m, 5)
  }
  init(m: Int64, x: Int64) {
    super(n: m)
    this.m = m + x
  }
  public open override func show(): String { super.show() + " Mid(${this.m})" }
}

class Three {
  let v: Int64
  init(a: Int64, b!: Int64 = 7, c!: Int64 = 9) { this(a, b, c, 0) }
  init(x: Int64, y: Int64, z: Int64, w: Int64) {
    this.v = x * 1000 + y * 100 + z * 10 + w
  }
}

main() {
  let e = 2
  match (e) {
    case 0 | 2 where e < 1 => println("g0")
    case 0 | 2 => println("g2")
    case _ => println("other")
  }
  match (e) {
    case 0 | 2 where 2 < 1 => println("c0")
    case _ => println("cn")
  }
  for (x in [E.A, E.B, E.C(0), E.C(2), E.C(9)]) {
    println(classify(x, 1))
    println(classify(x, -1))
  }
  println(Base().show())
  println(Mid().show())
  println(Mid(m: 8).show())
  println("${Three(1).v + Three(1, b: 2).v}")
}
// 预期输出: 3080
