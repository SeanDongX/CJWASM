// w100c：sealed 接口同包内实现合法（6.2.1.2(6)：sealed 仅限制跨包继承/实现/扩展）。
sealed interface Shape {
    func area(): Int64
}

class Square {
    var side: Int64
    init(s: Int64) {
        this.side = s
    }
}

extend Square <: Shape {
    public func area(): Int64 {
        return this.side * this.side
    }
}

main(): Int64 {
    let sq = Square(6)
    @Assert(sq.area(), 36)
    return sq.area()  // 预期输出: 36
}
