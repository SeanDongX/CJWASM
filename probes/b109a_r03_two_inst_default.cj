interface Store<T> {
    func val(): T
    func dup(): T { return val() }
}
enum Box2<T> <: Store<T> {
    | B(T)
    public func val(): T {
        match (this) { case B(x) => x }
    }
}
main() {
    let s: Store<String> = Box2<String>.B("hi")
    println(s.val())
    println(s.dup())
    let n: Store<Int64> = Box2<Int64>.B(42)
    println(n.val())
    println(n.dup())
}
