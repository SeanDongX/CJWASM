// w146c 回归示例：异常文本化（Exception.toString）+ 构造/字段初始化顺序
func fieldInit(s: String, v: Int64): Int64 {
    println("field-init ${s}")
    return v
}

open class Base {
    var x: Int64 = fieldInit("Base.x", 1)
    var y: Int64 = fieldInit("Base.y", 2)
    init() {
        println("Base.init()")
    }
    init(v: Int64) {
        x = v
        y = v * 2
        println("Base.init(v) x=${x}")
    }
}

class Derived <: Base {
    var z: Int64 = fieldInit("Derived.z", 5)
    init() {
        println("Derived.init()")
    }
    init(v: Int64) {
        super(v + 10)
        println("Derived.init(v) after super z=${z}")
    }
}

class MyError <: Exception {
    public init(msg: String) {
        super(msg)
    }
}

open class LoudError <: Exception {
    public init(msg: String) {
        super(msg)
    }
    public override func toString(): String {
        return "Loud[" + message + "]"
    }
}

func mk(): Int64 {
    return 3
}

class Plain {
    var a: Int64 = mk()
    init() {}
}

main() {
    println("--- init order")
    let a = Base()
    println("a=${a.x},${a.y}")
    let b = Base(7)
    println("b=${b.x},${b.y}")
    let c = Derived()
    println("c=${c.x},${c.y},${c.z}")
    let d = Derived(9)
    println("d=${d.x},${d.y},${d.z}")
    println("plain.a=${Plain().a}")
    println("--- exception text")
    println(Exception("base").toString())
    println(Exception("").toString())
    let e0 = Exception("msg")
    println(e0.message)
    println(MyError("mine").toString())
    println("${MyError("interp")}")
    println(LoudError("loud").toString())
    let up: Exception = LoudError("up")
    println(up.toString())
    try {
        throw MyError("caught")
    } catch (x: MyError) {
        println(x.toString())
    }
    println(IllegalArgumentException("bad").toString())
    println(OverflowException("ovf").toString())
    println(OverflowException("").toString())
}
