// w227a: GC 模式下 String.empty 必须是合法的零长 GC 串（而非线性 i32 地址 0）。
// batch-226 为 `String.empty` 增加了真正的零长字符串字面量，但 CHIR 字面量的
// wasm 类型固定写成 I32；线性模式字符串是 i32 指针故正确，GC 模式字符串是
// `(ref null $Str)`，i32 值写入 ref 槽/参与 GC 字符串比较时 wasm 验证失配
//（expected ref but found i32），整个模块无效。修复：字面量按 str_val_ty 发射。
// 本示例同时覆盖从 Rune 集合构造字符串（ArrayList<Rune> 与 Array<Rune>），
// 确保两条路径在 --gc 与默认模式下输出一致。修复前 --gc 下本文件模块无效。
// 经 main 返回值输出整数校验和。
// 预期输出：7
import std.collection.*
func emptySize(): Int64 {
    let z = String.empty
    return z.size
}
main(): Int64 {
    var r = 0
    // String.empty 的 size 为 0。
    if (emptySize() == 0) { r = r + 1 }
    // 从 ArrayList<Rune> 构造（元素含多字节码点）。
    let al = ArrayList<Rune>([r'\u{4E4C}', r'\u{0021}'])
    if (String(al) == "乌!") { r = r + 2 }
    // 从 Array<Rune> 构造。
    let arr: Array<Rune> = [r'1', r'a', r'一']
    if (String(arr) == "1a一") { r = r + 4 }
    return r
}
