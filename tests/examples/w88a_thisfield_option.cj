// w88a: this.<字段容器>[下标]=值（HashMap put / ArrayList set）、
//       Option<自引用递归 class> 提取后读取嵌套 ArrayList 元素、
//       `open` 作为普通标识符
import std.collection.*

class Holder {
    let m: HashMap<String, Int64>
    let a: ArrayList<Int64>
    init() {
        this.m = HashMap<String, Int64>()
        this.a = ArrayList<Int64>()
        this.a.add(7)
        this.a.add(8)
        this.a.add(9)
    }
    // D1: 显式 this. 基址的集合下标写
    func putDirect(k: String, v: Int64): Unit { this.m[k] = v }
    func putAlias(k: String, v: Int64): Unit {
        let loc = this.m
        loc[k] = v
    }
    func setDirect(i: Int64, v: Int64): Unit { this.a[i] = v }
    func get(k: String): Int64 {
        let o = this.m.get(k)
        match (o) {
            case Some(x) => return x
            case None => return 0 - 1
        }
    }
    func at(i: Int64): Int64 { return this.a[i] }
    // D3: 上下文关键字作成员方法名
    func open(): Int64 { return 42 }
}

// D2: 自引用递归 class，经 Option 提取后读取嵌套 ArrayList 元素
class Node {
    let name: String
    let kids: ArrayList<Node>
    init(name: String, kids: ArrayList<Node>) {
        this.name = name
        this.kids = kids
    }
}
func leaf(n: String): Node { return Node(n, ArrayList<Node>()) }
func wrap(): Option<Node> {
    let ks = ArrayList<Node>()
    ks.add(leaf("red"))
    ks.add(leaf("blue"))
    return Some(Node("root", ks))
}

main() {
    let h = Holder()
    h.putDirect("d", 1)
    h.putAlias("a", 2)
    h.setDirect(1, 888)
    let d = h.get("d")
    let a = h.get("a")
    println("map d=${d} a=${a}")
    println("list ${h.at(0)} ${h.at(1)} ${h.at(2)}")

    let o = wrap()
    match (o) {
        case Some(x) =>
            var out = ""
            for (k in x.kids) {
                if (out.size > 0) { out = out + "," }
                out = out + k.name
            }
            println("kids=${out}")
        case None => println("NONE")
    }

    // D3: open 是上下文关键字，可作普通标识符（变量与成员方法）
    let open = 5
    var openCount = open + 1
    println("open=${open} openCount=${openCount} method=${h.open()}")
    println("done")
}
// 预期输出: done
