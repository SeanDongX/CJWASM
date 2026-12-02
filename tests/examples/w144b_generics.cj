// w144b 回归示例：复合赋值接收者单次求值 + 泛型显式类型实参核验
//
// 覆盖：
// 1. `h.get().n += 5` / `getCounter().n *= 2` —— 接收者为方法调用/自由函数调用时
//    只求值一次（cjc 1.0.5 实测日志 `G` 一次，而非旧实现的两次）。
// 2. 类不可变字段 / struct 值返回的复合赋值仍应拒收（负例，见探针 b144b_s05/s06）。
// 3. `id<Int64>` / `id<String>` 等显式类型实参的合法实例化。
// 4. `where T <: Measurable` 约束：显式/隐式实例化满足约束时被接受。

interface Measurable {
    func value(): Int64
}

class Meter <: Measurable {
    public func value(): Int64 { 7 }
}

class Counter {
    var n: Int64 = 10
}

class Holder {
    func get(): Counter {
        println("G")
        c
    }
    var c = Counter()
}

var hc = Counter()

func getCounter(): Counter {
    println("F")
    hc
}

func id<T>(x: T): T { x }

func measure<T>(x: T) where T <: Measurable {
    println(x.value())
}

main() {
    let h = Holder()
    h.get().n += 5
    println(h.c.n)
    getCounter().n *= 2
    println(hc.n)
    println(id<Int64>(41))
    println(id<String>("hi"))
    measure<Meter>(Meter())
    measure(Meter())
}
