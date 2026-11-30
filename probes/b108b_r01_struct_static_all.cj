// b108b_r01: w105/w107 回归 — struct static 全组合（static var/let/func/λ
// 裸静态访问、static 函数间裸调用、class static 对照）。
struct SD {
    static var counter: Int64 = 10
    static let name: String = "sd"
    static func add(n: Int64): Int64 {
        counter = counter + n
        return counter
    }
    static func peek(): Int64 {
        return counter
    }
    static func label(): String {
        return name + "#" + peek().toString()
    }
    static func run(): Int64 {
        let f = { => add(2) }
        let g = { x: Int64 => x + peek() }
        f()
        counter = counter + g(1)
        return peek()
    }
}

class CK {
    static var total: Int64 = 5
    static func bump(): Int64 {
        total = total + 1
        return total
    }
    static func get(): Int64 {
        return total
    }
}

main() {
    println(SD.peek())
    println(SD.add(5))
    println(SD.label())
    println(SD.counter)
    println(SD.run())
    println(SD.counter)
    println(CK.get())
    println(CK.bump())
    println(CK.total)
    let h = { => SD.add(1) }
    println(h())
    println(SD.counter)
}
