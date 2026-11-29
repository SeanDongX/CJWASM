// w79: String.toArray() 为 Array<UInt8>（4 字节元素槽，与 cjc 签名一致）——
// 显式标注 Array<UInt8> 后下标/for-in/fromUtf8 均按 UInt8 读取；未标注时同样。
main() {
    let s = "a\u{4e2d}b"
    let bytes: Array<UInt8> = s.toArray()
    println(bytes.size)
    println(bytes[0])
    println(bytes[1])
    for (b in bytes) {
        println(b)
    }
    let arr = s.toArray()
    println(arr.size)
    println(arr[2])
    println(String.fromUtf8(bytes))
    println(String.fromUtf8(arr))
    println("done")
}
// 预期输出: done
