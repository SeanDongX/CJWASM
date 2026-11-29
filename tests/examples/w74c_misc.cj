// w74c 回归：泛型枚举经泛型类字段渲染（D6）+ 嵌套元组二级索引（D8）
enum Rslt<T, E> where T <: ToString, E <: ToString {
    | Ok(T)
    | Err(E)
    func render(): String {
        match (this) {
            case Ok(v) => "ok:" + v.toString()
            case Err(e) => "err:" + e.toString()
        }
    }
}

class Holder<T, E> where T <: ToString, E <: ToString {
    let r: Rslt<T, E>
    init(r: Rslt<T, E>) { this.r = r }
    public func show(): String { return r.render() }
}

main(): Int64 {
    // D6：显式类型注解驱动枚举实例化 + 方法内 match 载荷 toString
    let o: Rslt<Int64, String> = Rslt<Int64, String>.Ok(7)
    let h = Holder<Int64, String>(o)
    println(h.show())
    let e: Rslt<Int64, String> = Rslt<Int64, String>.Err("bad")
    println(Holder<Int64, String>(e).show())
    // D6：仅经泛型类字段持有（局部无类型注解）
    let h2 = Holder<Int64, String>(Rslt<Int64, String>.Ok(42))
    println(h2.show())
    // D6：直接调用泛型枚举方法
    println(o.render())

    // D8：嵌套元组二级/三级索引
    let nt = (1, (2, "x"))
    println(nt[0])
    println(nt[1][0])
    println(nt[1][1])
    let deep = (1, (2, (3, "z")))
    println(deep[1][1][0])
    println(deep[1][1][1])
    return 0
}
// 预期输出: 0
