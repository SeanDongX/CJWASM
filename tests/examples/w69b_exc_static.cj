// w69b 回归：异常/Option/静态成员
// D1 None.getOrThrow 可捕获、D2 getOrDefault(闭包)、D6 try{return callee()} 捕获、
// D16 static let 直接读取、D17 static func 内读取 static prop、
// D20 Exception 子类方法内无条件引用继承字段 message。

class Config {
    static let BASE: Int64 = 10
    static var counter: Int64 = 0
    static func bump(): Int64 {
        counter = counter + BASE
        return counter
    }
}

class Registry {
    static var count: Int64 = 0
    static prop label: String {
        get() { return "REG" }
    }
    static prop summary: String {
        get() { return label + "#" + count.toString() }
    }
    static func register(): String {
        count = count + 1
        return summary
    }
}

class AppErr <: Exception {
    let code: Int64
    init(m: String, c: Int64) {
        super(m)
        code = c
    }
    public override func toString(): String {
        return "AppErr(${code}:${message})"
    }
}

func inner(): Int64 {
    throw Exception("boom")
}

func guarded(): Int64 {
    try {
        return inner()
    } catch (e: Exception) {
        println("guarded caught ${e.message}")
        return -1
    }
}

main(): Int64 {
    // D1：None.getOrThrow 抛 NoneValueException（可捕获）
    let n: Option<Int64> = None
    try {
        println(n.getOrThrow())
    } catch (e: Exception) {
        println("none-threw ${e.message}")
    }
    // D2：getOrDefault(默认闭包)
    let o: Option<Int64> = Some(5)
    println(o.getOrDefault({ => 0 }))
    println(n.getOrDefault({ => 99 }))
    let os: Option<String> = Some("hi")
    println(os.getOrDefault({ => "x" }))
    // D6：try 内 return callee() 的异常被本 try 捕获
    println(guarded())
    // D16：static let/var 直接读取（含 String）
    println(Config.BASE)
    println(Config.bump())
    println(Config.counter)
    // D17：static func 内再读 static prop
    println(Registry.label)
    println(Registry.register())
    println(Registry.register())
    // D20：Exception 子类方法内裸 message / 自有字段
    let e = AppErr("bad-input", 7)
    println(e.toString())
    println(e.message)
    return 0
}
