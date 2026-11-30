// w99c：扩展导出语义（同包泛型约束扩展 + 扩展成员）——单包内应正常可用
interface Shape {
    func area(): Int64
}

public class Box<T> {}

extend<T> Box<T> where T <: Shape {
    public func describe(): Int64 {
        42
    }
}

public struct Sq <: Shape {
    public func area(): Int64 {
        7
    }
}

main() {
    let b = Box<Sq>()
    println(b.describe())
}

// 预期输出: 42
