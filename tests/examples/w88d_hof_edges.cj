// w88d: 小边 —— String/类元素 HOF（removeIf/map）λ 形参签名、类内裸调用方法级泛型方法、
//        上下文关键字作 λ 形参名 / 泛型形参名
import std.collection.*

class P {
    var name: String
    var age: Int64
    init(n: String, a: Int64) {
        name = n
        age = a
    }
}

class Calc {
    func show<U>(x: U): String where U <: ToString {
        return "[" + x.toString() + "]"
    }
    func go(): String {
        return show<Int64>(7)
    }
}

func applyF(f: (Int64) -> Int64): Int64 {
    return f(5)
}

func boxGet<open>(v: open): open {
    return v
}

main() {
    // 1) ArrayList<String>.removeIf —— 注解/未注解 λ 形参
    let ss = ArrayList<String>()
    ss.add("a")
    ss.add("bb")
    ss.add("ccc")
    ss.removeIf({ s: String => s == "bb" })
    ss.removeIf({ s => s == "a" })
    print("rmStr:")
    for (s in ss) { print(" ${s}") }
    println("")

    // 2) Array<String>.map —— 注解/未注解
    let arr = ["x", "y", "z"]
    let m1 = arr.map({ s: String => s + "!" })
    let m2 = arr.map({ s => s + "?" })
    print("map1:")
    for (s in m1) { print(" ${s}") }
    println("")
    print("map2:")
    for (s in m2) { print(" ${s}") }
    println("")

    // 3) Option<String>.map —— 内联链 getOrThrow
    let os = Option<String>.Some("hi")
    println("opt=${os.map({ s: String => s + "~" }).getOrThrow()} ${os.map({ s => s + "#" }).getOrThrow()}")

    // 4) ArrayList<P>.removeIf + Array<P>.map（class 元素 ref 形参 / 非元素型返回）
    let ps = ArrayList<P>()
    ps.add(P("a", 1))
    ps.add(P("b", 2))
    ps.add(P("c", 3))
    ps.removeIf({ p: P => p.age < 2 })
    ps.removeIf({ p => p.age > 2 })
    print("rmCls:")
    for (p in ps) { print(" ${p.name}") }
    println("")
    let src = [P("d", 4), P("e", 5)]
    let ages = src.map({ p: P => p.age })
    let names = src.map({ p => p.name })
    print("ages:")
    for (a in ages) { print(" ${a}") }
    println("")
    print("names:")
    for (s in names) { print(" ${s}") }
    println("")

    // 5) Option<P>.map（class 载荷内联链返回 String / Int64）
    let op = Option<P>.Some(P("f", 6))
    println("optCls=${op.map({ p: P => p.name }).getOrThrow()} ${op.map({ p => p.age }).getOrThrow()}")

    // 6) 类内裸调用方法级泛型方法
    let c = Calc()
    println("calc=${c.go()} direct=${c.show<Int64>(9)}")

    // 7) 上下文关键字作 λ 形参名 / 泛型形参名
    let r = applyF({ open: Int64 => open + 1 })
    println("ctxLambda=${r} ctxGeneric=${boxGet<Int64>(5)}")
    // 末行为单整数（r + boxGet = 6 + 5），供系统测试提取「预期=实际」。
    println(r + boxGet<Int64>(5))
}
// 预期输出: 11
