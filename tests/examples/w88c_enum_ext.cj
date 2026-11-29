// w88c: 枚举字面量/构造器作接收者的实例方法、枚举 static prop、局部函数捕获
//       mutable 变量（装箱回写）、泛型扩展中的泛型方法单态化、class 下标 set 形态
//       （operator [] 写入就地修改接收者）
class Wrap<T> {
    var v: T
    init(v: T) {
        this.v = v
    }
}

extend<T> Wrap<T> {
    func get2(): T {
        this.v
    }
    func mapped<U>(f: (T) -> U): Wrap<U> {
        Wrap<U>(f(this.v))
    }
}

enum E {
    Red | Blue(Int64)
    func label(): String {
        match (this) {
            case Red => "red"
            case Blue(n) => "blue${n}"
        }
    }
    func num(): Int64 {
        match (this) {
            case Red => 0
            case Blue(n) => n
        }
    }
    static prop count: Int64 {
        get() {
            2
        }
    }
}

class Box {
    var data: Array<Int64>
    init() {
        data = [1, 2, 3, 4]
    }
    operator func [](i: Int64): Int64 {
        data[i] * 10
    }
    operator func [](i: Int64, value!: Int64): Unit {
        data[i] = value
    }
}

func compose(a: Int64): Int64 {
    var total = 0
    func add(x: Int64) {
        total += x
    }
    add(a)
    add(a * 2)
    total
}

main() {
    println(Red.label())
    println(Blue(5).label())
    println(Blue(5).num())
    println(E.count)
    let w = Wrap<Int64>(7)
    println(w.get2())
    let w2 = w.mapped({ x: Int64 => x * 2 })
    println(w2.get2())
    let b = Box()
    b[0] = 7
    println(b.data[0])
    println(b[0])
    println(compose(2))
    println("done")
}
// 预期输出: done
