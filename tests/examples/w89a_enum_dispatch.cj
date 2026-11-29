// w89a: 枚举实现接口的接口派发（唯一实现者静态回退）、自定义 == 参与载荷比较、
//       枚举作 HashMap/HashSet 键（hashCode/op_eq 派发）、元组-枚举 match 穷尽性
import std.collection.*

interface Named {
    func name(): String
    func greet(): String {
        "hi ${name()}"
    }
}

enum Op <: Named {
    Add | Sub | Mul
    public func name(): String {
        match (this) {
            case Add => "add"
            case Sub => "sub"
            case Mul => "mul"
        }
    }
}

enum Key <: Hashable & Equatable<Key> {
    Alpha(Int64) | Beta
    public func hashCode(): Int64 {
        match (this) {
            case Alpha(n) => n
            case Beta => 77
        }
    }
    public operator func ==(o: Key): Bool {
        match ((this, o)) {
            case (Alpha(a), Alpha(b)) => a == b
            case (Beta, Beta) => true
            case _ => false
        }
    }
}

enum Tag {
    None | Some(Int64)
}

func pair(x: Tag, y: Tag): String {
    match ((x, y)) {
        case (None, None) => "nn"
        case (None, Some(_)) => "ns"
        case (Some(_), Some(_)) => "ss"
        case (Some(_), None) => "sn"
    }
}

main() {
    let n: Named = Add
    println(n.greet())
    println(n.name())
    let list: Array<Named> = [Add, Sub, Mul]
    for (x in list) {
        println(x.greet())
    }
    println(Alpha(1) == Alpha(2))
    println(Alpha(3) == Alpha(3))
    println(Beta == Beta)
    let m = HashMap<Key, Int64>()
    m[Alpha(1)] = 10
    m[Beta] = 20
    println(m.contains(Alpha(1)))
    println(m.contains(Alpha(2)))
    println(m[Beta])
    let s = HashSet<Key>()
    s.add(Alpha(5))
    s.add(Alpha(5))
    println(s.size)
    println(pair(None, Some(9)))
    println(pair(Some(1), None))
    println("done")
}
// 预期输出: done
