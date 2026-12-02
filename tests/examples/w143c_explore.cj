// w143c: 复合赋值左值单次求值语义（cjc 1.0.5 实测对齐）
// a[idx()] += rhs()：idx 只求值一次、先于 RHS；元素值先读后写。
var log: String = ""
func idx0(): Int64 { log += "I"; 0 }
func idx1(): Int64 { log += "I"; 1 }
func rhs5(): Int64 { log += "R"; 5 }

class Box {
    public var arr: Array<Int64> = [1, 2, 3]
    public var x: Int64 = 1
    public func bump(): Int64 {
        this.arr[idx1()] += rhs5()
        return this.arr[1]
    }
}

var garr: Array<Int64> = [1, 2, 3]
func getArr(): Array<Int64> { log += "A"; return garr }

var gbox: Box = Box()
func getBox(): Box { log += "G"; return gbox }

var aliasArr: Array<Int64> = [5]
func mutateAnd1(): Int64 { aliasArr[0] = 100; return 1 }

main() {
    // 1) 数组下标只求值一次（I 一次 + R 一次）
    var a = [1, 2, 3]
    a[idx0()] += rhs5()
    println(a[0])
    println(log)

    // 2) 各复合运算符
    var b = [3, 20, 17, 1, 16, 6, 6, 6]
    b[0] *= 5
    b[1] /= 5
    b[2] %= 5
    b[3] <<= 3
    b[4] >>= 2
    b[5] &= 3
    b[6] |= 9
    b[7] ^= 3
    println(b[0])
    println(b[1])
    println(b[2])
    println(b[3])
    println(b[4])
    println(b[5])
    println(b[6])
    println(b[7])

    // 3) this 字段下标 / 类字段下标
    let bx = Box()
    println(bx.bump())
    println(log)

    // 4) 复杂接收者表达式只求值一次（ExprIndex）
    log = ""
    getArr()[idx0()] += rhs5()
    println(garr[0])
    println(log)

    // 5) 元素读取先于 RHS（别名修改不影响本次计算）
    aliasArr[0] += mutateAnd1()
    println(aliasArr[0])

    // 6) 索引变量被 RHS 修改时仍以原索引写入
    var i: Int64 = 0
    func bumpIdx(): Int64 { i = 2; return 5 }
    var c = [10, 20, 30]
    c[i] += bumpIdx()
    println(c[0])
    println(c[2])
    println(i)

    // 7) 下界异常时 RHS 不求值
    log = ""
    func badIdx(): Int64 { log += "I"; return 5 }
    var d = [1, 2, 3]
    try {
        d[badIdx()] += rhs5()
    } catch (e: IndexOutOfBoundsException) {
        println("IOOB")
    }
    println(log)

    // 8) String 变量复合赋值
    log = ""
    var s = "ab"
    s += "cd"
    println(s)
}
