// w117b 回归：mut prop 的 setter 按接收者运行期 type-id 虚派发。修复前
// `obj.prop = v` 依静态类型直连 setter：接口类型引用回退为字段写入（写到
// 错误偏移，读回 0），父类类型引用调用基类 setter（子类覆写不生效）。
interface Named {
    prop name: String
    mut prop score: Int64
}
class Person <: Named {
    private var s: Int64
    init(s: Int64) { this.s = s }
    public prop name: String { get() { "p" } }
    public mut prop score: Int64 {
        get() { s }
        set(v) { s = v }
    }
}
open class Base {
    protected var v: Int64 = 0
    protected open mut prop x: Int64 {
        get() { v }
        set(n) { v = n }
    }
}
class Derived <: Base {
    protected override mut prop x: Int64 {
        get() { v * 2 }
        set(n) { v = n + 1 }
    }
}
main() {
    let n: Named = Person(1)
    n.score = 30
    println(n.score)
    let b: Base = Derived()
    b.x = 5
    println(b.x)
    let d = Derived()
    d.x = 7
    println(d.x)
}
// 预期输出: 16
