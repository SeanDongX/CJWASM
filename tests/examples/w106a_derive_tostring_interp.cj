// w106a: @Derive[ToString] on struct/class registers the ToString interface,
// so string interpolation ${x} is accepted (1.3.6(4)); previously cjwasm
// rejected it because only the synthesized method, not the interface, was seen.
import std.deriving.*

@Derive[ToString]
struct Pair<T> {
    Pair(let a: T, let b: T) {}
}

@Derive[ToString]
class Item {
    Item(let name: String) {}
}

main() {
    let p = Pair<Int64>(1, 2)
    println("p=${p}")
    let it = Item("x")
    println("i=${it}")
}
// 预期输出: i=Item(name:x)
