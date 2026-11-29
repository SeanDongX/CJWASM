// GC 容器载荷 Any 迁移（PLAN §10 item3）：Option<Any> / Array<Any> 按 GC 容器
// 承载 Any 盒 ref（--gc）；默认线性路径一致。覆盖 size / 下标 / match / getOrThrow / ??。
// 预期输出: 127
main(): Int64 {
    var r = 0
    let a: Any = 7
    let s: Any = "hi"

    // Array<Any>：长度 / 下标 / toString
    let arr: Array<Any> = [a, s]
    if (arr.size == 2) {
        r = r + 1
    }
    if (arr[0].toString() == "7") {
        r = r + 2
    }
    if (arr[1].toString() == "hi") {
        r = r + 4
    }

    // Option<Any>：Some / ?? / getOrThrow
    let o: Option<Any> = Some(s)
    if (((o ?? a).toString()) == "hi") {
        r = r + 8
    }
    if (o.getOrThrow().toString() == "hi") {
        r = r + 16
    }
    let n: Option<Any> = None
    if (((n ?? a).toString()) == "7") {
        r = r + 32
    }

    // match 提取 Any 盒
    match (o) {
        case Some(x) =>
            if (x is String) {
                r = r + 64
            }
        case None => ()
    }
    return r
}
