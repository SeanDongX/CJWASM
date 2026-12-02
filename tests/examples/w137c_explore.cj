// w137c 探底 LV 回归示例：异常层级/catch 匹配/finally 与接口默认方法/扩展冲突。
// cjc 1.0.5 与 cjwasm stdout 逐字节一致（各段注释为实测输出）。

open class BizErr <: Exception {
    init(msg: String) { super(msg) }
}

class PayErr <: BizErr {
    init(msg: String) { super(msg) }
}

func throwLeaf(): Int64 {
    throw PayErr("pay")
}

func finallyReturn(): Int64 {
    try {
        return 1
    } finally {
        return 2
    }
}

func finallyPreserve(): Int64 {
    try {
        return 3
    } finally {
        println("fin")
    }
}

interface Greeter {
    func greet(): String {
        return "default"
    }
}

interface Base {
    func f(): Int64 { return 1 }
}

interface Derived <: Base {
    func f(): Int64 { return 2 }
}

interface Chain {
    func name(): String
    func describe(): String {
        return "name=" + name()
    }
}

interface Box<T> {
    func get(): T
    func show(): String { return "box" }
}

class Plain <: Greeter {}

class Overrider <: Greeter {
    public func greet(): String { return "class" }
}

class D <: Derived {}

class A1 <: Chain {
    public func name(): String { return "A1" }
}

class B1 <: Chain {
    public func name(): String { return "B1" }
}

class IntBox <: Box<Int64> {
    var v: Int64 = 42
    public func get(): Int64 { return v }
}

interface Calc {
    func add(a: Int64, b: Int64): Int64 { return a + b }
    func twice(x: Int64): Int64 { return add(x, x) }
}

class CalcImpl <: Calc {}

// 接口默认 greet() 与不同签名的扩展重载共存：零参调用须解析到默认实现。
class WithExt <: Greeter {}

extend WithExt {
    public func greet(x: Int64): String { return "ext" }
}

main() {
    // catch 沿继承链匹配 + message 访问
    try {
        throw PayErr("boom")
    } catch (e: BizErr) {
        println("Mid: ${e.message}") // Mid: boom
    }

    // 放宽到 Exception 捕获 + 多 catch 顺序（先匹配者胜）
    try {
        throw PayErr("x")
    } catch (e: Exception) {
        println("Exc: ${e.message}") // Exc: x
    }

    // 抛出跨函数 + finally 覆盖 return
    try {
        println(throwLeaf()) // 不执行
    } catch (e: PayErr) {
        println("Leaf: ${e.message}") // Leaf: pay
    } finally {
        println("finally") // finally
    }
    println(finallyReturn()) // 2
    println(finallyPreserve()) // fin / 3

    // 跨函数抛异常在二元表达式求值中传播，由具体类型捕获
    try {
        let z = throwLeaf() - throwLeaf()
        println(z)
    } catch (e: PayErr) {
        println("rt caught") // rt caught
    }

    // 接口默认实现：直接调用与经接口变量调用
    println(Plain().greet()) // default
    let g: Greeter = Plain()
    println(g.greet()) // default
    // 类覆盖默认实现
    println(Overrider().greet()) // class
    // 子接口覆盖父接口默认实现
    println(D().f()) // 2
    // 默认方法体调用抽象成员 → 运行期按实现者动态派发
    println(A1().describe()) // name=A1
    println(B1().describe()) // name=B1
    // 泛型接口默认实现
    println("${IntBox().get()} ${IntBox().show()}") // 42 box
    // 默认方法调用同接口内默认方法
    println(CalcImpl().twice(21)) // 42
    // 扩展重载不得抢占同签名的接口默认实现
    println(WithExt().greet()) // default
    println(WithExt().greet(7)) // ext
}
// 预期输出: ext
