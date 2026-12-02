// w120c: 整数取负/除法溢出（OverflowException "sub"/"div"）、负移位与越界移位消息
// （ArithmeticException）对齐 cjc 1.0.5；同批收紧 match 标量/类型测试选择子穷尽性。
func neg(a: Int64): Int64 { -a }
func divi(a: Int64, b: Int64): Int64 { a / b }
func shl(a: Int64, b: Int64): Int64 { a << b }
enum E { A | B }
func pick(e: E): Int64 {
    match (e) {
        case A => 10
        case B => 20
    }
}
main() {
    try { neg(Int64.Min) } catch (e: OverflowException) { println("neg:" + e.message) }
    try { divi(Int64.Min, -1) } catch (e: OverflowException) { println("div:" + e.message) }
    try { shl(1, -1) } catch (e: ArithmeticException) { println("shl:" + e.message) }
    println(neg(5))
    let r = match (pick(B)) {
        case n where n > 15 => n
        case _ => 0
    }
    println(r)
}
// 预期输出: 20
