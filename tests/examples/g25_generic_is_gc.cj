// 阶段 25a：泛型 class 的 `is` / `as` 判型（GC 模式 Any 盒 + 静态主体）。
// 泛型 class 目标的静态类型是「模板名 + 实参」，运行期对象头写入的是单态化
// 实例名（C$Int64）的 type-id；GC 判型路径须与线性路径/虚派发同源归一到实例名。
//
// 本轮适配：
//  1) gc_any_test_for_type：accepted_ids 以归一后的实例名求祖先链（此前以模板名
//     C 求链 → 恒空 → `x: Any is C<Int64>` 恒 false）；
//  2) lower_any_box_is_gc：可空 ref.test 对 null 返真，Any 盒非 Ref 载荷族的
//     v_ref 恒为 null → 先排除 null 再判型（此前 `x: Any = 42; x is D` 误为 true）；
//  3) lower_any_as_cast_gc：同一 null 守卫，避免对 null 的非空 ref.cast trap。
// 默认 / --gc / --gc+proto 三模式输出一致，且与 cjc 一致。
class C<T> {
    C(let v: T) {}
}

class D {
    D() {}
}

main(): Int64 {
    let ci = C<Int64>(5)
    let cs = C<String>("x")
    let x: Any = ci
    let y: Any = cs
    // Any 盒上的泛型实例判型（实例名归一）
    println(x is C<Int64>)
    println(x is C<String>)
    println(y is C<String>)
    println(y is C<Int64>)
    // 无关类 / 非类载荷（null 守卫）
    println(x is D)
    let n: Any = 42
    println(n is D)
    // 非 Any 静态主体
    println(ci is C<Int64>)
    println(ci is C<String>)
    // as（命中 / 未命中）
    let a = x as C<Int64>
    let b = x as C<String>
    match (a) {
        case Some(v) => println("hit")
        case None => println("miss")
    }
    match (b) {
        case Some(v) => println("hit")
        case None => println("miss")
    }
    return 0
}

// 预期输出: 0
