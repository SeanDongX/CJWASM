// w130c：Option<nullary 枚举> 嵌套匹配判别、接口默认方法写 mut prop、String 单字节越界
enum Color { | Red | Green | Blue }
func name(o: Option<Color>): Int64 {
    match (o) {
        case Some(Red) => 10
        case Some(Green) => 20
        case Some(Blue) => 30
        case None => 0
    }
}
interface Counter {
    mut prop n: Int64
    func bump(): Unit { n = n + 1 }
}
class C <: Counter {
    private var _n: Int64 = 0
    public mut prop n: Int64 {
        get() { _n }
        set(v) { _n = v }
    }
}
main() {
    println(name(Some(Red)))
    println(name(Some(Green)))
    println(name(Some(Blue)))
    println(name(None))
    let c = C()
    c.bump()
    c.bump()
    c.bump()
    println(c.n)
    let s = "ab"
    try {
        println(s[5])
    } catch (e: IndexOutOfBoundsException) {
        println(99)
    }
    println(7)
}
// 预期输出: 7
