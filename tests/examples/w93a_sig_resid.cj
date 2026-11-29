// w93a: 泛型类函数类型字段单态化调用 + this() 委派默认/命名实参回归示例
class Box<T> {
    let f: (T, T) -> Bool

    init(f: (T, T) -> Bool) {
        this.f = f
    }

    func call(a: T, b: T): Bool {
        this.f(a, b)
    }
}

func lt(a: Int64, b: Int64): Bool {
    a < b
}

class C {
    var x: Int64
    var y: Int64

    init(a: Int64, b!: Int64 = 100) {
        x = a
        y = b
    }

    init() {
        this(5)
    }

    init(s: String) {
        this(s.size)
    }
}

main() {
    let b = Box<Int64>(lt)
    println(b.call(1, 2))
    println(b.call(5, 2))
    let c = C()
    println("${c.x} ${c.y}")
    let d = C("abcdef")
    println("${d.x} ${d.y}")
    println(c.y + d.y)
}
// 预期输出: 200
