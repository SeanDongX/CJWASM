// w227a: GC 模式下整数 toString(radix:) 的结果必须是合法的 GC 串。
// 整数 `toString(radix: n)` 经线性串助手 `__i64_to_str_radix` /
// `__u64_to_str_radix` 返回线性 i32 指针；线性模式直接使用正确，GC 模式下
// String 是 GC array，把该 i32 值当 String 消费（== / size / 拼接）会在 GC
// 串消费点触发 wasm 验证失配（expected ref but found i32），整个模块无效。
// 修复：--gc 下经 `__gc_linear_to_str` 转成 GC 串；修复前本文件模块无效。
// --gc 与默认路径输出必须一致。
// 经 main 返回值输出整数校验和。
// 预期输出：7
main(): Int64 {
    var r = 0
    if (255.toString(radix: 16) == "ff") { r = r + 1 }
    let s = 100.toString(radix: 2)
    if (s == "1100100") { r = r + 2 }
    if (s.size == 7) { r = r + 4 }
    return r
}
