// w111a（正向回归）：batch-110 探底 XXXI 的 8 个 sema 过接受缺口的相邻合法形态。
// 覆盖：泛型枚举正确类型实参、泛型接口匹配实例化、Bool 守卫、HashSet.remove 的
// Bool 返回、HashMap.addIfAbsent 的 Option 返回、`is` 正确实参个数、
// 解包后解构到 Int64 载荷的算术、枚举实现 ToString 后的字符串插值。
import std.collection.*

interface Getter<T> {
    func get(): T
}

enum GetBox<T> <: Getter<T> {
    | G(T)
    public func get(): T {
        match (this) {
            case G(v) => v
        }
    }
}

enum GBox<T> {
    | V(T)
    | Empty
    public func hasValue(): Bool {
        match (this) {
            case V(_) => true
            case Empty => false
        }
    }
}

struct SWrap<T> {
    SWrap(let v: T) {}
}

enum Box<T> {
    | B(T)
    | N
}

enum Shade <: ToString {
    | Dark
    public func toString(): String {
        return "dark"
    }
}

func makeBox(v: Int64): Option<Box<Int64>> {
    return Some(Box<Int64>.B(v))
}

main(): Int64 {
    var ok = true
    let x: GBox<Int64> = GBox<Int64>.V(7)
    ok = ok && x.hasValue()
    let g: Getter<String> = GetBox<String>.G("q")
    ok = ok && g.get() == "q"

    let w = SWrap<Int64>(5)
    var guarded = false
    match (w.v) {
        case n where n > 0 => guarded = true
        case _ => guarded = false
    }
    ok = ok && guarded

    let s = HashSet<Int64>()
    s.add(1)
    let removed: Bool = s.remove(1)
    ok = ok && removed

    let m = HashMap<String, Int64>()
    let old: Option<Int64> = m.addIfAbsent("k", 1)
    let absent = match (old) {
        case None => true
        case Some(_) => false
    }
    ok = ok && absent

    ok = ok && (w is SWrap<Int64>)

    let boxed: Option<Box<Int64>> = makeBox(1)
    let sum = match (boxed) {
        case Some(v) => match (v) {
            case B(n) => n
            case N => 0
        }
        case None => 0
    }
    ok = ok && (sum == 1)

    ok = ok && ("${Shade.Dark}" == "dark")
    if (ok) {
        return 42
    }
    return 0
}
// 预期输出: 42
