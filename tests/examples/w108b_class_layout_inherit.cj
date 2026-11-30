// w108b 回归：三级类继承的继承字段布局。子类对象必须按「父类扁平布局 + 自身字段」
// 分配（此前只统计自身 cd.fields，父类以类名主构造函数 `Base(let b)` 声明的成员
// 参数字段不入子类布局，`class Mid <: Base` 这类无自身字段的子类只分配 4 字节，
// 继承字段写入越界、读出堆垃圾高位）。
open class Base {
    Base(let b: Int64) {}
    public open func val(): Int64 {
        return b
    }
}

open class Mid <: Base {
    Mid(v: Int64) { super(v) }
    public open func val(): Int64 {
        return this.b + 100
    }
}

class Leaf <: Mid {
    Leaf(v: Int64) { super(v) }
    public func val(): Int64 {
        return this.b + 200
    }
}

class Extra <: Mid {
    var k: Int64
    init(v: Int64, k: Int64) {
        super(v)
        this.k = k
    }
    public func val(): Int64 {
        return this.b + this.k
    }
}

main(): Int64 {
    let b = Base(1)
    let m = Mid(2)
    let l = Leaf(3)
    let e = Extra(4, 5)
    println(b.val())
    println(m.val())
    println(l.val())
    println(e.val())
    let xs: Array<Base> = [Base(6), Mid(7), Leaf(8)]
    for (x in xs) {
        println(x.val())
    }
    println(m is Base)
    println(l is Mid)
    return 0
}
// 预期输出: 0
