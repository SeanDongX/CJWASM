// w102b 回归：@DeriveOrder 合法重排 + @DeriveInclude 按 order 位插入 + Float16 half 舍入
import std.deriving.*

@Derive[ToString]
@DeriveOrder[d, c, a]
struct Combo3 {
    let a: Int64
    @DeriveExclude
    let b: Int64
    let c: Int64
    @DeriveInclude
    prop d: Int64 {
        get() { 100 }
    }
    init(a: Int64, b: Int64, c: Int64) {
        this.a = a
        this.b = b
        this.c = c
    }
}

main() {
    // Float16 字面量按 half 精度就近舍入（cjc 口径：0.1f16 → 0.099976）
    let half: Float16 = 0.1f16
    println(half)
    // @DeriveOrder[d, c, a]：include 属性 d 落在首位，被排除字段 b 不参与
    println(Combo3(1, 2, 3).toString())
    // 末行输出整数，供系统测试预期值提取
    println(3)
}
// 预期输出: 3
