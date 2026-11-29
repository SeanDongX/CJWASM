// w92c: open interface（6.2.1.2(11)）与 public package 声明解析回归示例
public package w92c_demo

open interface Shape {
    func area(): Int64
}

class Square <: Shape {
    let s: Int64
    init(s: Int64) {
        this.s = s
    }
    public func area(): Int64 {
        s * s
    }
}

main() {
    let sq = Square(3)
    println(sq.area())
}
// 预期输出: 9
