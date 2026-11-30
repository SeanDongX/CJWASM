// w104a：struct mut 方法中写 var 字段并读回（经 struct static let 常量参与运算）。
// Counter.bump 为 struct 的 static let（=7）；run 为 mut 方法，循环中
// this.hits = this.hits + Counter.bump。此前 struct 的 static 字段初始化器未生成、
// 全局槽未分配，Counter.bump 读得 0，导致 run 恒返回 0（静默错值）。修复后与
// cjc 一致：run(4)=28、run(1)=35。cjc 1.0.5 可编译，stdout 逐字节一致。
struct Counter {
    static let bump: Int64 = 7
    var hits: Int64

    init() {
        this.hits = 0
    }

    public mut func run(n: Int64): Int64 {
        var i = 0
        while (i < n) {
            this.hits = this.hits + Counter.bump
            i = i + 1
        }
        return this.hits
    }
}

main() {
    var c = Counter()
    println(c.run(4))
    println(c.run(1))
}
// 预期输出: 35
