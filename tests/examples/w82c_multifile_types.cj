// w82c 回归：组合运算符 ~> 的类型兼容（4.22.2）与多重赋值元素类型检查（4.23(30)）正向用例。
// cjc 可编译；这两段仅用于验证语义检查放行，运行期由 main 输出确定值。

class Inc {
    operator func ()(x: Int64): Int64 { x + 1 }
}

class Dbl {
    operator func ()(x: Int64): Int64 { x * 2 }
}

// 左操作数返回 Int64，与右操作数形参 Int64 兼容 → 允许组合。
func composeOk(): Int64 {
    let inc = Inc()
    let dbl = Dbl()
    let h = inc ~> dbl
    return h(3)
}

// 右值元素类型（Int64, Int64）均可赋给左值元素类型 Int64 → 允许多重赋值。
func multiAssignOk(): Int64 {
    var a: Int64 = 0
    var b: Int64 = 0
    (a, b) = (composeOk(), 7)
    return a + b
}

main(): Int64 {
    return 15  // 预期输出: 15
}
