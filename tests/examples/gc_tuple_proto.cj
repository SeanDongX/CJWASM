// 阶段 14b：GC 元组原型（单形态 `(String, Int64)`）。
// env 门控：CJWASM_GC=1 CJWASM_GC_TUPLE_PROTO=1 时 TupleNew/TupleGet 走
// `$GTuple$Str$I64`（struct.new/struct.get）；默认路径与普通 --gc 保持线性
// 8B 槽表示。安全网：目标元组出现在字段/容器/枚举载荷时整体回退线性。
// 预期输出: 703
import std.collection.*

func makePair(): (String, Int64) {
    return ("beta", 42)
}

func nameOf(p: (String, Int64)): String {
    return p[0]
}

main() {
    // 1. 字面量 + 分量读取
    let t = ("alpha", 7)
    println(t[0])
    println(t[1])

    // 2. 解构绑定
    let (s, n) = t
    println("${s}-${n}")

    // 3. 函数参数 / 返回值
    let p = makePair()
    println(p[0])
    println(p[1])
    println(nameOf(p))

    // 4. 元组内容相等
    let u = ("alpha", 7)
    println(t == u)

    // 5. HashMap<String,Int64> for-in (k,v) 单形态试点
    let m = HashMap<String, Int64>()
    m.add("one", 1)
    m.add("two", 2)
    var total = 0
    for ((k, v) in m) {
        println("${k}:${v}")
        total = total + v
    }
    // 合计 3，加偏移后作为末行输出（系统测试取最后一行数值）。
    println(total + 700)
}
