// w227a: GC 模式下，类内无前缀调用名与本类零参方法同名时，不得按名字把带实参
// 的调用错误解析成零参方法。
// `gcd(1, 2)` 位于方法 `gcd()` 内：裸名解析在 arity 键（`T.gcd$2`）缺失时直接
// 回退到 `T.gcd`，不校验形参数，于是把 2 实参调用解析为 0 参方法（实参被丢弃）。
// 该错误 call 在 GC 模式（引用类型方法/实参）下使 wasm 验证失败、整模块无效
//（std.math.numeric BigInt 测试的真实形态）；即使勉强合法也会得到错误值。
// 修复：裸名回退仅在形参数与实参数相容时接受，否则留待未知调用/导入函数路径。
// 修复前 --gc 下本文件输出 10（错误调用零参方法），修复后与默认路径一致。
// --gc 与默认路径输出必须一致。
// 经 main 返回值输出整数校验和。
// 预期输出：1
import std.math.numeric.*
class T {
    public func gcd(): Int64 { return 9 }
    public func use(): Int64 {
        return gcd(1, 2) + 1
    }
}
main(): Int64 { return T().use() }
