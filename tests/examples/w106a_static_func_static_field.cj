// w106a: struct static funcs referencing static var/let and Option static state
// (previously lowering failed with "变量未定义: slot" because struct static
// funcs were not registered in the struct's static context).
struct Store {
    static var count: Int64 = 0
    static var slot: Option<Int64> = None
    static let base: Int64
    static func put(v: Int64) {
        slot = Some(v)
        count = count + 1
    }
    static func take(): Option<Int64> {
        let r = slot
        slot = None
        return r
    }
    static init() {
        base = 100
    }
}

main() {
    Store.put(7)
    Store.put(8)
    println(Store.count)
    println(Store.base)
    println(Store.take().getOrThrow())
    println(Store.take().isNone())
}
// 预期输出: true
