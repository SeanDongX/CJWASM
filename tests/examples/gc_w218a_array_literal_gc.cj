// w218a: GC 模式数组字面量路径——大小读取、元素赋值、内联 ArrayList 构造、
// 空 Array<String> 字面量。--gc 与默认路径输出必须一致。
// 经 main 返回值输出整数校验和。
// 预期输出：31
main(): Int64 {
    var r = 0
    let arr = [0, 1, 2]
    if (arr.size == 3) { r = r + 1 }
    if (arr[2] == 2) { r = r + 2 }
    arr[0] = 3
    if (arr[0] == 3) { r = r + 4 }
    if (ArrayList<Int64>([1, 2, 3]).size == 3) { r = r + 8 }
    let emptyStr: Array<String> = []
    if (emptyStr.size == 0) { r = r + 16 }
    return r
}
