// §pkg3(d)：--gc 下 String.hashCode() —— 与默认路径 `__str_wyhash` 逐位一致的
// wyhash 内容哈希（GC array-i8 逐字节拷到线性 scratch 后复用线性助手）。
// 同串同哈希 / 异串异哈希 / 空串稳定；末尾折叠真实哈希位，任何数值偏差都会改变输出。
// 预期输出: 6267
main(): Int64 {
    var r = 0

    // 同内容同哈希
    if ("hello".hashCode() == "hello".hashCode()) { r = r + 1 }
    // 异内容异哈希
    if ("a".hashCode() != "b".hashCode()) { r = r + 2 }
    if ("abc".hashCode() != "abd".hashCode()) { r = r + 4 }
    // 空串哈希稳定
    let e = ""
    if (e.hashCode() == "".hashCode()) { r = r + 8 }
    // UTF-8 多字节内容（按字节求哈希）
    if ("你好".hashCode() == "你好".hashCode()) { r = r + 16 }

    // 折叠真实哈希位（内容派生，跨路径必一致）
    let s = "cangjie"
    let h = s.hashCode()
    r = r + (h & 255)
    r = r + ((h >> 16) & 255) * 1000

    return r
}
