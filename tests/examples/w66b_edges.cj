// w66b: batch-65 遗留边修复回归
//  1 Any 装箱扩展（方法实参 / 返回值 / 容器元素 / 字段）
//  2 接口类型模式（按「对象实现了该接口」判别）
//  3 Array 视图切片（s[0]=v 写回原数组；切片传参同样写回）
//  4 ArrayList / HashSet 由另一集合构造
//  5 extend 实现接口的多实现者派发
//  6 一元运算符虚派发
//  7 Option<T> 类型实参传播
import std.collection.*

interface Showable {
    func show(): String
}
class Dog <: Showable {
    public func show(): String { return "dog" }
}
class Rock { }
class Box {
    var v: Any = 0
    func set(x: Any) { v = x }
}
func takeAny(x: Any): String {
    match (x) {
        case i: Int64 => return "int"
        case s: String => return "str"
        case b: Bool => return "bool"
        case p: Showable => return "showable"
        case _ => return "other"
    }
}
func retAny(): Any { return 7 }

interface Greet { func hi(): Int64 }
class A { }
class B { }
extend A <: Greet { public func hi(): Int64 { return 1 } }
extend B <: Greet { public func hi(): Int64 { return 2 } }

open class Base {
    public open operator func -(): Int64 { return 1 }
}
class Derived <: Base {
    public override operator func -(): Int64 { return 2 }
}

func setAt(arr: Array<Int64>, i: Int64, v: Int64) {
    arr[i] = v
}

class Counter {
    private var _n: Int64
    init(n: Int64) { _n = n }
    mut prop n: Int64 {
        get() { _n }
        set(v) { _n = v * 2 }
    }
}

main() {
    // 1 Any 装箱
    let box = Box()
    box.set(5)
    println(takeAny(box.v))
    let ar: Array<Any> = [1, "x"]
    println(takeAny(ar[0]))
    println(takeAny(ar[1]))
    println(takeAny(retAny()))
    // 2 接口类型模式
    println(takeAny(Dog()))
    println(takeAny(Rock()))
    // 3 Array 视图切片
    let a = [10, 20, 30, 40]
    let s = a[1..3]
    s[0] = 99
    setAt(s, 1, 88)
    println(a[1])
    println(a[2])
    println(s.size)
    // 4 由集合构造容器
    let al = ArrayList<Int64>([1, 2, 3])
    let al2 = ArrayList<Int64>(al)
    al2.add(4)
    println(al2.size)
    println(al.size)
    let hs = HashSet<Int64>([5, 6, 7])
    let hs2 = HashSet<Int64>(hs)
    println(hs2.size)
    println(hs2.contains(6))
    // 5 extend 接口多实现派发
    let gs: Array<Greet> = [A(), B()]
    for (g in gs) {
        println(g.hi())
    }
    // 6 一元运算符虚派发
    let base: Base = Derived()
    println(-base)
    // 7 Option<T> 类型实参传播
    let opt = Option<Int64>.Some(4)
    println(opt.map({v => v * 2}))
    let noneStr: Option<String> = None
    println(noneStr)
    println(Option<String>.Some("ok"))
    // mut prop setter 经 RTTI 头后的字段布局写入（get/set 一致）
    let ct = Counter(3)
    println(ct.n)
    ct.n = 5
    println(ct.n)
}
