// w145a 回归示例：复合赋值接收者链的单次求值（多层链 / 带参方法 / 下标 / 接口）
//
// cjc 1.0.5 实测：`d.getC().inner.x op= v` 等方法调用出现在接收者链中时，
// 接收者只求值一次；带额外形参的方法、数组下标接收者同样如此。
// 本示例与 cjc 的 stdout 逐字节一致。

class Leaf {
    var n: Int64
    init(v: Int64) { n = v }
}

struct Pair {
    var v: Int64
    init(x: Int64) { v = x }
}

class Box {
    var leaf: Leaf
    var pair: Pair
    init() {
        leaf = Leaf(10)
        pair = Pair(20)
    }
}

interface Getter {
    func get(i: Int64): Leaf
}

class Depot <: Getter {
    var leaf: Leaf
    init() { leaf = Leaf(30) }
    public func get(i: Int64): Leaf {
        print("Q")
        leaf
    }
}

class Root {
    var box: Box
    init() { box = Box() }
    func getBox(): Box {
        print("G")
        box
    }
    func getById(idx: Int64): Box {
        print("P")
        box
    }
    func getInline(idx: Int64) {
        print("U")
        box
    }
    func getLeaf(): Leaf {
        print("L")
        box.leaf
    }
    func getLeafOf(idx: Int64): Leaf {
        print("K")
        box.leaf
    }
    var arr: Array<Leaf> = [Leaf(1), Leaf(2), Leaf(3)]
    func getArr(): Array<Leaf> {
        print("A")
        arr
    }
}

var seq = 0

func nextIdx(): Int64 {
    seq += 1
    print("X")
    seq
}

func rhs(): Int64 {
    print("R")
    5
}

func makeLeaf(): Leaf {
    print("M")
    Leaf(0)
}

main() {
    let r = Root()
    // 多层链：接收者 getBox() 只求值一次，中间 struct 字段原地写入。
    r.getBox().pair.v += 1
    println(r.box.pair.v)
    // 带参方法 + struct 中间字段 + RHS 求值顺序（读字段 → RHS）。
    r.getById(7).pair.v += rhs()
    println(r.box.pair.v)
    // 带参、无返回标注（尾表达式为字段）的方法。
    r.getInline(2).leaf.n += 3
    println(r.box.leaf.n)
    // 数组下标接收者（下标表达式带副作用，只求值一次）。
    let a = [Leaf(1), Leaf(2), Leaf(3)]
    a[nextIdx()].n += 10
    println(a[1].n)
    // 方法返回数组后下标。
    r.getArr()[0].n += 100
    println(r.arr[0].n)
    // 接口类型接收者的带参方法。
    let g: Getter = Depot()
    g.get(1).n += 200
    println("done")
    // 自由函数返回值的临时对象写入（结果丢弃，调用一次）。
    makeLeaf().n += 300
    // 只读方法接收者单次求值。
    r.getLeaf().n += 400
    println(r.box.leaf.n)
    r.getLeafOf(3).n += 500
    println(r.box.leaf.n)
}
