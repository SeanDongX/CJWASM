// w131c: 窄整型移位截断/按位取反 + IntNative 构造 + 泛型元组类型实参推断。
func i8(): Int8 { Int8(1) }
func u8(): UInt8 { UInt8(200) }
func rev<A, B>(p: (A, B)): (B, A) { (p[1], p[0]) }
func idt<T>(x: T): T { x }
main() {
    let a = i8()
    println(a << 7)
    let b = u8()
    println(b << 1)
    println(!a)
    let n = IntNative(5)
    println(!n)
    let r = rev((3, "three"))
    println(r[0])
    println(r[1])
    let q = idt((7, 8))
    println(q[0] + q[1])
}
// 预期输出: 15
