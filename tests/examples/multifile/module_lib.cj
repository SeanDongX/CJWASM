// 模块库文件 - 提供工具函数
package examples.lib

// 跨包使用需显式 public（顶层声明默认 internal，仅包内可见）。
public func add(a: Int64, b: Int64) : Int64 {
    return a + b
}

public func multiply(a: Int64, b: Int64) : Int64 {
    return a * b
}

public func square(x: Int64) : Int64 {
    return x * x
}
