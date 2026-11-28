// 回归测试 w57a：Some(x) 构造后 match 绑定读槽 + struct 值语义补全 + init 重载消歧。
// 覆盖：
//   1) Option<Class> 经 let 绑定后 match Some(y) 读到正确载荷
//   2) Option<String> 载荷 concat
//   3) struct 嵌套字段深拷贝（改外层不影响被复制的内层）
//   4) struct 数组元素赋值拷贝
//   5) 同 arity 不同形参类型的 init 重载按类型消歧
//   6) struct 参数/返回值按值传递（返回副本独立）
// 预期输出: 6

class Dog {
    var name: String
    init(n: String) { this.name = n }
    func sound(): String { return "woof:" + this.name }
}

struct Inner {
    var v: Int64
    init(v: Int64) { this.v = v }
}

struct Outer {
    var a: Int64
    var inner: Inner
    init(a: Int64, inner: Inner) { this.a = a; this.inner = inner }
}

class Ov {
    var tag: String
    init(a: Int64, b: String) { this.tag = "str:" + b }
    init(x: String, y: Int64) { this.tag = "int:" + x }
}

func identity(o: Outer): Outer { return o }

main(): Int64 {
    var ok = 0

    // 1) Option<Class> 经 let 绑定后 match
    let d = Dog("rex")
    let od: Option<Dog> = Some(d)
    match (od) {
        case Some(y) => if (y.sound() == "woof:rex") { ok = ok + 1 } else { ok = ok }
        case None => ok = ok
    }

    // 2) Option<String> 载荷 concat
    let s: String = "hi"
    let os: Option<String> = Some(s)
    match (os) {
        case Some(z) => if (z + "!" == "hi!") { ok = ok + 1 } else { ok = ok }
        case None => ok = ok
    }

    // 3) 嵌套 struct 字段深拷贝
    var i1 = Inner(5)
    var o1 = Outer(0, i1)
    o1.inner.v = 77
    if (i1.v == 5 && o1.inner.v == 77) { ok = ok + 1 } else { ok = ok }

    // 4) struct 数组元素赋值拷贝
    var arr = [Inner(1), Inner(2)]
    var src = Inner(50)
    arr[0] = src
    src.v = 51
    if (arr[0].v == 50) { ok = ok + 1 } else { ok = ok }

    // 5) 同 arity 不同类型 init 重载
    let a1 = Ov(1, "B")
    let a2 = Ov("S", 2)
    if (a1.tag == "str:B" && a2.tag == "int:S") { ok = ok + 1 } else { ok = ok }

    // 6) struct 参数/返回按值传递
    var x = Outer(1, Inner(2))
    let y = identity(x)
    x.a = 5
    if (y.a == 1) { ok = ok + 1 } else { ok = ok }

    println(ok)
    return ok
}
