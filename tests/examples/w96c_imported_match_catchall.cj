// w96c 回归：导入类型选择子的 match 带兜底 `_` / 覆盖静态类型的类型测试时不误报未穷尽（4.4(14)）
import std.collection.*

main(): Int64 {
  let xs: ArrayList<Int64> = ArrayList<Int64>()
  xs.add(3)
  var r = 0
  // 导入类型的 class 选择子 + 兜底 `_`：放行。
  match (xs) {
    case _ => r = 7
  }
  // 覆盖选择子静态类型的类型测试（头名与标注一致）：放行。
  let ys: ArrayList<Int64> = ArrayList<Int64>()
  match (ys) {
    case _: ArrayList<Int64> => r = r + 5
  }
  return r
}
// 预期输出: 12
