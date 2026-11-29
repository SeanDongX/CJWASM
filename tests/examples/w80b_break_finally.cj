// w80b: break/continue 跨越 try-finally —— finally 在 break/continue 生效前执行
main() {
    var fin_count = 0
    for (i in 0..4) {
        try {
            if (i == 2) { break }
            println("body ${i}")
        } finally {
            fin_count = fin_count + 1
            println("fin ${i}")
        }
    }
    for (i in 0..3) {
        try {
            if (i == 0) { continue }
            println("cont ${i}")
        } finally {
            fin_count = fin_count + 1
            println("cfin ${i}")
        }
    }
    var n = 0
    while (n < 4) {
        try {
            n = n + 1
            if (n == 3) { break }
            println("w ${n}")
        } finally {
            fin_count = fin_count + 1
            println("wfin ${n}")
        }
    }
    println(fin_count)
}
// 预期输出: 9
