// GC 基准 6/6: strings —— String 拼接 churn（字符串对象分配即弃）
// 每轮把字面量与一个非恒定 local 拼接，生成新的 String，只取 size 累加即丢。
// 用固定串拼接（不经 toString）保证 cjc 1.0.5 与 cjwasm 均可编译，且输出
// checksum 完全确定。
// 预期：cjwasm 线性 bump 分配器在 ~50 万次后触及 16MB 上限 trap；
//       --gc 下 String 为 wasm array i8（宿主回收），堆有界。
main(): Unit {
    // run_gc.py / run_v5.py 会按此行改写 N 做 stress/std 测试
    let n: Int64 = 400000
    let mid: String = "middle"
    var checksum: Int64 = 0
    var i: Int64 = 0
    while (i < n) {
        let s = "prefix-" + mid + "-suffix"
        checksum = checksum + s.size
        i = i + 1
        if (i % 100000 == 0) {
            println("MILE strings i=${i} checksum=${checksum}")
        }
    }
    println("BENCH strings n=${n} checksum=${checksum}")
}
