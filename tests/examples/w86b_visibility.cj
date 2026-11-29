// w86b 包/导入/扩展可见性正例：public 顶层声明跨文件/跨包可见；private 顶层声明仅本文件可见。
// cjc 1.0.5 与 cjwasm 均可编译，运行输出固定（同包内 helper 调用私有声明合法）。
package demo.visibility

private func helper(x: Int64): Int64 { return x + 1 }

public func add(a: Int64, b: Int64): Int64 { return a + b }

public func mul(a: Int64, b: Int64): Int64 { return a * b }

main(): Int64 {
    return helper(add(2, 3) + mul(2, 3))
}
// 预期输出: 12
