// b108b_r05: w107 回归 — static 方法内 λ 的静态作用域（裸读/写 static 字段、
// 裸调 static 函数、局部捕获混用）。
struct L {
    static var base: Int64 = 4
    static func helper(n: Int64): Int64 {
        return n + base
    }
    static func run(seed: Int64): Int64 {
        let read = { => base }
        let call = { x: Int64 => helper(x) }
        let mix = { x: Int64 => x + seed + base }
        base = base + read()
        let r = call(1) + mix(2)
        return r
    }
    static func write(n: Int64): Int64 {
        let w = { => 
            base = base + n
            base
        }
        return w()
    }
}

main() {
    println(L.base)
    println(L.run(10))
    println(L.base)
    println(L.write(3))
    println(L.base)
    let f = { => L.helper(5) }
    println(f())
}
