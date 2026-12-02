// GC 任务包 #4 阶段 3：泛型单态化实例 Box$Any 的 Any 字段 = GC 盒 ref（$AnyBox）。
// 覆盖：Box<Any> 装入 Int64 / String / 类实例；读取 .value 后 as Int64 / as String
//       （match 解包）/ is T / toString；Box<Any> 作为 Any 参数→Box<Any> 返回值跨函数；
//       多个 Box<Any> 同时存活、字段互不干扰。
// --gc 与默认路径输出必须一致。最终经 main 返回值输出整数校验和。
// 注：`Option<String> == Some(...)` 与 `Any as 类` 在**默认路径**为既有缺口（与本项
//     无关，--gc 反而正确），故 String 走 match 表达式解包、类只做 is 判型。
// 预期输出：2687
class Point {
    var x: Int64
    init(v: Int64) { this.x = v }
}

class Box<T> {
    var value: T
    init(v: T) { this.value = v }
}

func make(v: Any): Box<Any> {
    return Box<Any>(v)
}

func unwrapInt(b: Box<Any>): Int64 {
    match (b.value as Int64) {
        case Some(n) => return n
        case None => return -1
    }
}

main(): Int64 {
    var r = 0

    // (1) Box<Any> 装 Int64：字段 as / is / toString
    let b1 = Box<Any>(42)
    if (b1.value is Int64) { r = r + 1 }
    if (b1.value as Int64 == Some(42)) { r = r + 2 }
    if (b1.value.toString() == "42") { r = r + 4 }

    // (2) Box<Any> 装 String：is + match 解包 + toString
    let b2 = Box<Any>("hello")
    if (b2.value is String) { r = r + 8 }
    let s = match (b2.value as String) { case Some(x) => x case None => "<none>" case _ => "<none>" }
    if (s == "hello") { r = r + 16 }
    if (b2.value.toString() == "hello") { r = r + 32 }

    // (3) Box<Any> 装类实例：is 判型（as 类走默认路径既有缺口，不在本示例断言）
    let b3 = Box<Any>(Point(7))
    if (b3.value is Point) { r = r + 64 }

    // (4) 跨函数：Any 参数 → Box<Any> 返回 → 解箱
    let b4 = make(99)
    if (unwrapInt(b4) == 99) { r = r + 512 }

    // (5) 多实例同时存活，字段互不干扰
    let b5 = Box<Any>("world")
    let b6 = Box<Any>(1000)
    if (b2.value.toString() == "hello" && b5.value.toString() == "world") { r = r + 1024 }
    if (b6.value as Int64 == Some(1000)) { r = r + 1024 }

    // 校验和：1+2+4+8+16+32+64+512+1024+1024 = 2687
    return r
}
