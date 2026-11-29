// w79b 回归：虚派发 + 容器载荷 + (size, initElement) 构造。
// - D5：abstract 基类方法体内对「经接口声明、子类实现」方法（name）的无前缀
//       虚调用（单/多实现者），须按运行期类型派发（此前返回 0 / 单实现者被
//       3.2.3.3 误拒）。
// - D1：递归 enum 的 HashMap/ArrayList 容器载荷，match 内读取元素
//       （m.get(k).getOrThrow() / for-in）不得损坏（此前空串 / NUL）。
// - D6：ArrayList/Array(size, { i => ... }) 构造：size 与逐元素初值正确
//       （此前 size 恒 0、越界读、跨构造器闭包串味）。
// 预期输出: 0
import std.collection.*
import std.sort.*

interface State {
    func name(): String
}

abstract class BaseState <: State {
    protected let id: Int64
    init(id: Int64) { this.id = id }
    public func label(): String { return "${name()}#${id}" }
}

class Running <: BaseState {
    init(id: Int64) { super(id) }
    public override func name(): String { return "running" }
}

class Paused <: BaseState {
    init(id: Int64) { super(id) }
    public override func name(): String { return "paused" }
}

enum Json {
    | JStr(String)
    | JNum(Int64)
    | JArr(ArrayList<Json>)
    | JObj(HashMap<String, Json>)
}

func join(xs: ArrayList<String>): String {
    let sb = StringBuilder()
    var first = true
    for (x in xs) {
        if (!first) {
            sb.append(",")
        }
        first = false
        sb.append(x)
    }
    return sb.toString()
}

func render(j: Json): String {
    match (j) {
        case JStr(s) => return "\"${s}\""
        case JNum(n) => return n.toString()
        case JArr(xs) =>
            let parts = ArrayList<String>()
            for (x in xs) {
                parts.add(render(x))
            }
            return "[" + join(parts) + "]"
        case JObj(m) =>
            let keys = ArrayList<String>()
            for (k in m.keys()) {
                keys.add(k)
            }
            sort<String>(keys)
            let parts = ArrayList<String>()
            for (k in keys) {
                parts.add("\"${k}\":" + render(m.get(k).getOrThrow()))
            }
            return "{" + join(parts) + "}"
    }
}

main(): Int64 {
    // D5：单实现者 + 多实现者的接口方法无前缀虚派发
    let a: BaseState = Running(7)
    println(a.label())
    let b: BaseState = Paused(9)
    println(b.label())

    // D1：递归 enum 的 HashMap / ArrayList 容器载荷元素读取
    let inner = HashMap<String, Json>()
    inner["n"] = Json.JNum(42)
    inner["s"] = Json.JStr("ok")
    let arr = ArrayList<Json>()
    arr.add(Json.JNum(1))
    arr.add(Json.JObj(inner))
    println(render(Json.JObj(inner)))
    println(render(Json.JArr(arr)))

    // D6：(size, initElement) 构造
    let al = ArrayList<Int64>(3, { i => i * 10 })
    for (x in al) {
        print("${x},")
    }
    println()
    let ar = Array<Int64>(4, { i => i * i })
    for (x in ar) {
        print("${x},")
    }
    println()
    let af = ArrayList<Float64>(2, { i => Float64(i) + 0.5 })
    for (x in af) {
        print("${x},")
    }
    println()
    return 0
}
