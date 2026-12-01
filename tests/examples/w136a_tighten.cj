// w136a：Ty::Container 与包限定残余收紧回归示例。
//
// cjc 1.0.5 实测：
//   - `StringBuilder.capacity` / `.size` 为 Int64 属性；`Option<StringBuilder>?.capacity`
//     为 `Option<Int64>`（空串容量 32）。
//   - 内建容器的 `first`/`last` 为 Option<T> 属性；`Option<ArrayList>?.first`
//     为 `Option<Option<T>>`（`?.` 包装一层）。
//   - `size` 为 Int64 属性；`Option<ArrayList>?.size` 为 `Option<Int64>`。
//   - 容器上不存在的成员（如 HashSet.first、ArrayStack.first、LinkedList.capacity）
//     在可选链上同样被拒收。
import std.collection.*

main(): Int64 {
    var ok: Int64 = 0

    // StringBuilder 非泛型容器：capacity/size 为 Int64 属性。
    let sb = StringBuilder()
    if (sb.capacity == 32) { ok = ok + 1 }
    if (sb.size == 0) { ok = ok + 1 }

    // Option<StringBuilder>?.capacity → Option<Int64>。
    let ob: Option<StringBuilder> = Some(StringBuilder())
    let cb: Option<Int64> = ob?.capacity
    if (cb.getOrThrow() == 32) { ok = ok + 1 }
    let nb: Option<StringBuilder> = None
    let cn: Option<Int64> = nb?.capacity
    if (cn.isNone()) { ok = ok + 1 }

    // 容器 first/last 属性（Option<T>）；可选链再包一层。
    let a = ArrayList<Int64>([5, 6])
    let f: Option<Int64> = a.first
    let l: Option<Int64> = a.last
    if (f.getOrThrow() == 5) { ok = ok + 1 }
    if (l.getOrThrow() == 6) { ok = ok + 1 }
    let oa: Option<ArrayList<Int64>> = Some(ArrayList<Int64>([5, 6]))
    let of: Option<Option<Int64>> = oa?.first
    if (of.getOrThrow().getOrThrow() == 5) { ok = ok + 1 }
    let none: Option<ArrayList<Int64>> = None
    let onf: Option<Option<Int64>> = none?.first
    if (onf.isNone()) { ok = ok + 1 }

    // size 属性：容器 Int64，可选链 Option<Int64>。
    if (a.size == 2) { ok = ok + 1 }
    let sz: Option<Int64> = oa?.size
    if (sz.getOrThrow() == 2) { ok = ok + 1 }

    // HashMap 的 size / isEmpty() 经可选链访问。
    let m = HashMap<String, Int64>()
    m["k"] = 1
    let om: Option<HashMap<String, Int64>> = Some(m)
    let msz: Option<Int64> = om?.size
    if (msz.getOrThrow() == 1) { ok = ok + 1 }
    println(om?.isEmpty())

    // 预期输出: 11
    return ok
}
