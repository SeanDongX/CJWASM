// w227a: GC 模式下 Unit / 空元组的 toString() 必须是合法的 GC 串。
// batch-226 为 `().toString()` 增加了 "()" 字面量，但 CHIR 字面量的 wasm 类型
// 固定写成 I32；线性模式字符串是 i32 指针故正确，GC 模式字符串是
// `(ref null $Str)`，i32 值参与 GC 字符串比较/size 时 wasm 验证失配
//（expected ref but found i32），整个模块无效。修复：按 str_val_ty 发射。
// 修复前 --gc 下本文件模块无效。
// --gc 与默认路径输出必须一致。
// 经 main 返回值输出整数校验和。
// 预期输出：3
func f(): Unit {}
main(): Int64 {
    var r = 0
    let s = f().toString()
    if (s == "()") { r = r + 1 }
    if (s.size == 2) { r = r + 2 }
    return r
}
