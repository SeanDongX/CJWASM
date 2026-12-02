// w119b：接口菱形继承——子接口显式覆写默认实现后，实现类的虚派发取最派生默认体；
// 经不同父接口路径继承同一默认实现且未覆写时由 sema 拒收。
interface A {
    func m(): Int64 {
        1
    }
}
interface B <: A {}
interface C <: A {}
interface E <: B & C {
    func m(): Int64 {
        2
    }
}
class D <: E {}
main() {
    let d: D = D()
    println(d.m())
    let a: A = d
    println(a.m())
}
// 预期输出: 2
