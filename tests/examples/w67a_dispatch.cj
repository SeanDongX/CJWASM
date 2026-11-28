// w67a: 派发/继承组合面
//  - D1  抽象类抽象 prop 经抽象类引用/模板方法读取（按 type-id 虚派发到子类 getter）
//  - h03 override prop getter 内的 super.prop（非虚调用父类 getter）
//  - D2  接口继承链 I3 <: I2 <: I1，经父接口类型引用调用默认方法派发到最派生默认体
//  - D10 泛型 struct 实现接口，经接口类型调用 get/size 派发到单态化结构体实现
//  - D17 import 别名泛型容器（ArrayList as AL）按真实容器布局访问
import std.collection.ArrayList as AL

abstract class Shape {
    public prop name: String
    public func area(): Int64
    public func describe(): String { return "${name} area=${area()}" }
}

class Circle <: Shape {
    var r: Int64
    init(r: Int64) { this.r = r }
    public override prop name: String {
        get() { return "circle" }
    }
    public override func area(): Int64 { return 3 * r * r }
}

class Square <: Shape {
    var s: Int64
    init(s: Int64) { this.s = s }
    public override prop name: String {
        get() { return "square" }
    }
    public override func area(): Int64 { return s * s }
}

open class Base {
    var x: Int64
    init(x: Int64) { this.x = x }
    public open prop label: String {
        get() { return "base${x}" }
    }
}

class Derived <: Base {
    init(x: Int64) { super(x) }
    public override prop label: String {
        get() { return "derived(" + super.label + ")" }
    }
}

interface I1 {
    func a(): String
    func tag(): String { return "I1" }
}

interface I2 <: I1 {
    func b(): String
    func tag(): String { return "I2" }
}

interface I3 <: I2 {
    func c(): String
    func tag(): String { return "I3" }
}

class C3 <: I3 {
    public func a(): String { return "a" }
    public func b(): String { return "b" }
    public func c(): String { return "c" }
}

func tagVia(i: I1): String { return i.tag() }

interface Container<T> {
    func get(): T
    func size(): Int64
}

struct Wrap<T> <: Container<T> {
    var v: T
    init(v: T) { this.v = v }
    public func get(): T { return v }
    public func size(): Int64 { return 1 }
}

func descr<T>(c: Container<T>): Int64 { return c.size() }

func applyIt<T>(c: Container<T>, f: (T) -> Int64): Int64 { return f(c.get()) }

main(): Int64 {
    let xs: Array<Shape> = [Circle(2), Square(3)]
    for (s in xs) {
        println(s.describe())
        println(s.name)
    }
    let d: Base = Derived(7)
    println(d.label)
    println(tagVia(C3()))
    let y: I2 = C3()
    println(y.tag())
    let z: I1 = C3()
    println(z.tag())
    let w = Wrap<Int64>(7)
    println(descr(w))
    println(applyIt(w, { x: Int64 => x * 2 }))
    let al = AL<Int64>()
    al.add(7)
    al.add(8)
    println(al.size)
    return 0
}
