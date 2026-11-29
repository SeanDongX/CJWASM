// w82f: 同 arity 重载按实参静态类型派发（自由函数 / 类方法 / extend 方法，Int8·UInt8·Float64·String 混合、重载互调、泛型与具体并存）
func tag(x: Int8): String { "i8:" + x.toString() }
func tag(x: UInt8): String { "u8:" + x.toString() }
func tag(x: Float64): String { "f64:" + x.toString() }
func tag(x: String): String { "str:" + x }

func conv(x: Int8): Int64 { conv(Int64(x)) + 1 }
func conv(x: Int64): Int64 { 1000 + x }

func pick<T>(x: T): String { "generic" }
func pick(x: Int64): String { "int64" }

class Calc {
    func op(x: Int8): Int64 { 1 }
    func op(x: UInt8): Int64 { 2 }
    func op(x: Float64): Int64 { 3 }
}

extend Int64 {
    func addv(x: Int8): Int64 { this + Int64(x) }
    func addv(x: UInt8): Int64 { this + 1000 + Int64(x) }
}

main() {
    println(tag(Int8(7)))
    println(tag(UInt8(7)))
    println(tag(Float64(1.5)))
    println(tag("hi"))
    println(conv(Int8(5)))
    println(pick(Int64(3)))
    println(pick("x"))
    let c = Calc()
    println(c.op(Int8(1)))
    println(c.op(UInt8(1)))
    println(c.op(Float64(1.0)))
    println(5.addv(Int8(1)))
    println(5.addv(UInt8(1)))
}
// 预期输出: 1006
