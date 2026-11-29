// w81b: 名字/作用域回归 —— 用户 get/set/remove/append/isEmpty 不被内建劫持(R3)、
//       类内无标注局部按方法返回类型推断(R2)、字段与别类方法同名可赋值(R8)、
//       match 分支绑定独立作用域(R1)、虚调用抛出后循环后继不执行(R10)
import std.collection.*

class Box1 {
    var x: Int64 = 0
    func get(k: Int64): Int64 { return x + k }
    func set(k: Int64, v: Int64): Unit { x = k + v }
    func remove(k: Int64): Int64 {
        x = x - k
        return x
    }
    func append(v: Int64): Unit { x = x + v }
    func isEmpty(): Bool { return x == 0 }
}

class Num {
    func half(): Float64 { return 9.0 }
    func div(): Float64 {
        let v = half()
        return v / 2.0
    }
}

class Tally {
    var hits: Int64 = 0
    func record(): Unit { hits = hits + 1 }
    func value(): Int64 { return hits }
}

class Counter {
    func hits(): Int64 { return 7 }
}

enum E {
    | N(Int64)
    | A
}

func arms(e: E): Int64 {
    match (e) {
        case N(v) => return v
        case A =>
            let v = 6
            match (v) {
                case 6 => return v
                case _ => return 0
            }
    }
}

class Boom <: Exception {
    init() {
        super("boom")
    }
}

interface H {
    func fire(): Unit
}

class OkH <: H {
    public func fire(): Unit {
        println("fire-ok")
    }
}

class BadH <: H {
    public func fire(): Unit {
        throw Boom()
    }
}

class Runner {
    var after: Int64 = 0
    func run(): Unit {
        let hs = ArrayList<H>()
        hs.add(OkH())
        hs.add(BadH())
        hs.add(OkH())
        for (h in hs) {
            h.fire()
        }
        after = 100
    }
}

main() {
    let b = Box1()
    b.set(2, 3)
    b.append(4)
    println("get=${b.get(1)}")
    println("remove=${b.remove(2)}")
    println("empty=${b.isEmpty()}")
    println("half=${Num().div()}")
    let t = Tally()
    t.record()
    println("hits=${t.value()} other=${Counter().hits()}")
    println("arms=${arms(A)}")
    let r = Runner()
    try {
        r.run()
    } catch (e: Boom) {
        println("caught")
    }
    println(r.after)
}
// 预期输出: 0
