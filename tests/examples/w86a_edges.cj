// w86a: 数值/下标/赋值小边回归 — UInt64/UIntNative 无符号有序比较、
//       ArrayList/Array 越界可捕获 IndexOutOfBoundsException、元组解构赋值、
//       Hashable struct 键缺失 NoneValueException
import std.collection.*

struct Key <: Hashable & Equatable<Key> {
    var a: Int64
    init(a: Int64) {
        this.a = a
    }
    public func hashCode(): Int64 {
        return a
    }
    public operator func ==(o: Key): Bool {
        return a == o.a
    }
    public operator func !=(o: Key): Bool {
        return !(this == o)
    }
}

func pair(): (Int64, Int64) {
    return (10, 20)
}

func idxOf(): Int64 {
    return 5
}

main() {
    // 1) 无符号有序比较
    let maxu: UInt64 = 18446744073709551615
    let five: UInt64 = 5
    println("cmp: ${maxu > five} ${five < maxu} ${maxu < five}")

    // 3) 元组解构赋值
    var a: Int64 = 1
    var b: Int64 = 2
    (a, b) = (b, a)
    var x: Int64 = 0
    var y: Int64 = 0
    (x, y) = pair()
    println("tuple: ${a} ${b} ${x} ${y}")

    // 2) ArrayList 下标越界（读/写）
    let al = ArrayList<Int64>([1, 2])
    var i = 2
    try {
        let v = al[i]
        println("unexpected ${v}")
    } catch (e: IndexOutOfBoundsException) {
        println("alist get caught")
    }
    try {
        al[i] = 9
        println("unexpected set")
    } catch (e: IndexOutOfBoundsException) {
        println("alist set caught")
    }
    println("alist ok: ${al[0]} ${al[1]}")

    // 2) Array 运行期越界
    let arr: Array<Int64> = [10, 20]
    let j = idxOf()
    try {
        let w = arr[j]
        println("unexpected ${w}")
    } catch (e: IndexOutOfBoundsException) {
        println("array caught")
    }

    // 4) Hashable struct 键缺失
    let m = HashMap<Key, Int64>()
    m.add(Key(1), 100)
    println("hit: ${m[Key(1)]}")
    try {
        let miss = m[Key(9)]
        println("unexpected ${miss}")
    } catch (e: NoneValueException) {
        println("map miss caught")
    }

    println("done")
}
// 预期输出: done
