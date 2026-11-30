// b108b_n04: 新面 — 泛型带载荷枚举的变体派发 + 泛型载荷绑定（Int64/String 两实例）。
// 注：泛型枚举实例经接口静态类型派发为已知单态化限制（接口方法解析到
// `GBox$Int64.kind` 而非模板名），已文档化，故此处覆盖直接变体派发面。
enum GBox<T> {
    | V(T)
    | Empty
}

main() {
    let ai: GBox<Int64> = V(5)
    match (ai) {
        case V(x) => println(x * 2)
        case Empty => println(0)
    }
    let bi: GBox<String> = V("z")
    match (bi) {
        case V(s) => println(s)
        case Empty => println("empty")
    }
    let ae: GBox<Int64> = Empty
    match (ae) {
        case V(x) => println(x)
        case Empty => println(-1)
    }
    let arr: Array<GBox<Int64>> = [V(1), Empty, V(3)]
    var s: Int64 = 0
    for (g in arr) {
        match (g) {
            case V(x) => s = s + x
            case Empty => s = s + 10
        }
    }
    println(s)
}
