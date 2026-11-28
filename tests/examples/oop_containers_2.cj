// OOP / 容器回归示例 2（batch-57 w57b）：
//  1) 接口默认方法（实现类未覆写时走接口默认实现，覆写时走子类）
//  2) Unit 返回的虚方法（run() 内 add() 走子类实现，经字段累计观测）
//  3) 同一函数内多个 for 循环复用同名变量，元素类型 Int64/Float64/String
//  4) HashMap 删除后探测链闭合（固定 16 桶线性探测下的删除空洞修复）
import std.collection.*

interface I {
    func f(): Int64 { return 1 }
    func g(): Int64
}

class A <: I {
    public func g(): Int64 { return 10 }
}

class B <: I {
    public func g(): Int64 { return 20 }
    public func f(): Int64 { return 2 }
}

open class Rec {
    var acc: Int64 = 0
    public open func add() { acc = acc + 1 }
    public func run() { add() }
}

class Rec2 <: Rec {
    public func add() { acc = acc + 10 }
}

main(): Int64 {
    // 1) 接口默认方法 + 覆写
    let a: I = A()
    let b: I = B()
    var r = a.f() + b.f()          // 1 + 2
    r = r + a.g() + b.g()          // + 10 + 20

    // 2) Unit 虚方法：x.run() 内 add() 派发到 Rec2（acc += 10）
    let x: Rec = Rec2()
    x.run()
    r = r + x.acc                  // + 10

    // 3) 同名循环变量、元素类型不同
    let xs = [1, 2, 3]
    for (v in xs) { r = r + v }            // + 6
    let ys = [0.5, 1.5]
    for (v in ys) { r = r + Int64(v) }     // + 0 + 1
    let zs = ["ab", "cde"]
    for (v in zs) { r = r + v.size }       // + 2 + 3

    // 4) HashMap 删除空洞：0/16/32 同落 0 号桶探测链，删 0 后 32 仍应可查
    let m = HashMap<Int64, Int64>()
    m[0] = 1
    m[16] = 2
    m[32] = 3
    m.remove(0)
    if (m.contains(32)) { r = r + m[32] }  // + 3
    if (m.contains(16)) { r = r + m[16] }  // + 2

    let sm = HashMap<String, Int64>()
    sm["k1"] = 1
    sm["k2"] = 2
    sm.remove("k1")
    if (sm.contains("k2")) { r = r + sm["k2"] }   // + 2
    if (!sm.contains("k1")) { r = r + 1 }          // + 1

    return r  // 预期输出: 63
}
