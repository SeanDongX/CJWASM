// w102a: struct init 体内的字面量/计算 RHS 必须正确求值（此前被静默归零）
struct Literal { let x: Int64; init() { this.x = 42 } }
struct Arith { let q: Int64; let r: Int64; init(a: Int64) { this.q = a; this.r = a * 3 } }
struct Defaulted {
    let base: Int64 = 7
    let doubled: Int64
    init(k: Int64) { this.doubled = this.base * 2 + k }
}
struct Reordered { let a: Int64; let b: Int64; init(p: Int64, q: Int64) { this.b = q; this.a = p } }
main() {
    println(Literal().x)
    println(Arith(5).r)
    let d = Defaulted(3)
    println(d.base + d.doubled)
    let r = Reordered(7, 8)
    println(r.a * 10 + r.b)
}
// 预期输出: 78
