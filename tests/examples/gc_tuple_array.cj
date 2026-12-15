// 阶段 15b：GC 元组元素级数组 `$GArr$GTuple$Str$I64`（Array<(String,Int64)>）。
// env 门控：CJWASM_GC=1 CJWASM_GC_TUPLE_PROTO=1 时元组数组为 GC array-of-ref，
// 元素（GC 元组 struct）按引用语义构造/下标/写入/迭代；元组 match 模式按
// struct.get 读取分量。默认路径与普通 --gc 保持线性 8B 元组槽表示。
// 预期输出: 624
func makePairs(): Array<(String, Int64)> {
    return [("a", 1), ("b", 2), ("c", 3)]
}

main() {
    let arr = makePairs()
    println(arr.size)
    println(arr[0][0])
    println(arr[2][1])

    arr[1] = ("bb", 20)
    println(arr[1][0])
    println(arr[1][1])

    var sum = 0
    for ((k, v) in arr) {
        println(k)
        sum = sum + v
    }

    let p = ("z", 6)
    match (p) {
        case (a, b) => println("${a}:${b}")
    }

    println(sum + 600)
}
