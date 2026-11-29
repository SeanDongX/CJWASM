// w84a：realistic 规模剖面 —— UInt64 无符号 `/ %` 与显式构造操作数乘法；
// `let ns = ...; ns.clone().toArray()` 链式 receiver 必须按局部精确类型
// (ArrayList) 而非 Array 分派（否则 BFS 队列读取错位、字符串引用成 NUL）；
// 循环体内被调函数抛出后循环必须终止并传播（否则计数器不前进而死循环）；
// 语句块尾的 if 表达式在一个被丢弃的非 Unit 语句之后仍须执行。
// cjc 1.0.5 可编译，stdout 逐字节一致。
import std.collection.*

class Edge2 {
    let name: String
    let w: Int64
    init(n: String, ww: Int64) {
        name = n
        w = ww
    }
}

class Graph2 {
    let adj: HashMap<String, ArrayList<Edge2>> = HashMap<String, ArrayList<Edge2>>()

    func addEdge(u: String, v: String, w: Int64): Unit {
        if (!adj.contains(u)) {
            adj[u] = ArrayList<Edge2>()
        }
        if (!adj.contains(v)) {
            adj[v] = ArrayList<Edge2>()
        }
        adj[u].add(Edge2(v, w))
    }

    func neighbors(u: String): ArrayList<Edge2> {
        if (adj.contains(u)) {
            return adj[u]
        }
        return ArrayList<Edge2>()
    }

    func bfs(start: String): ArrayList<String> {
        let order = ArrayList<String>()
        let visited = HashMap<String, Bool>()
        let queue = ArrayList<String>()
        queue.add(start)
        visited[start] = true
        var head = 0
        while (head < queue.size) {
            let u = queue[head]
            head = head + 1
            order.add(u)
            let ns = neighbors(u)
            let sortable = ns.clone().toArray()
            for (e in sortable) {
                if (!visited.contains(e.name)) {
                    visited[e.name] = true
                    queue.add(e.name)
                }
            }
        }
        return order
    }
}

func join(list: ArrayList<String>): String {
    let sb = StringBuilder()
    var first = true
    for (s in list) {
        if (!first) {
            sb.append(",")
        }
        sb.append(s)
        first = false
    }
    return sb.toString()
}

class BadErr <: Exception {
    init(m: String) {
        super(m)
    }
}

func mayThrow(k: Int64): Int64 {
    if (k < 3) {
        return k * 10
    }
    throw BadErr("boom")
}

func sumWithThrow(): Int64 {
    var acc = 0
    var i = 0
    try {
        while (i < 5) {
            acc = acc + mayThrow(i)
            i = i + 1
        }
    } catch (e: BadErr) {
        acc = acc + 1000
    }
    return acc
}

func dropOne(n: Int64): Int64 {
    return n - 1
}

func countDiscarded(n: Int64): Int64 {
    var b: Int64 = 0
    if (n > 0) {
        dropOne(n)
        if (b == 0) {
            b = 7
        } else {
            b = 8
        }
    }
    return b
}

main() {
    let maxu: UInt64 = 18446744073709551615
    let three: UInt64 = 3
    let seven: UInt64 = 7
    println("u64div=${maxu / three}")
    println("u64mod=${maxu % seven}")
    let p: UInt64 = UInt64(4294967295) * UInt64(4294967295)
    println("u64mul=${p}")

    let g = Graph2()
    g.addEdge("A", "B", 1)
    g.addEdge("A", "C", 1)
    g.addEdge("C", "B", 2)
    g.addEdge("B", "D", 5)
    g.addEdge("C", "D", 8)
    g.addEdge("D", "E", 3)
    g.addEdge("C", "E", 10)
    println("bfs=${join(g.bfs("A"))}")

    println("thr=${sumWithThrow()}")
    println("disc=${countDiscarded(5)}")
    println("done")
}

// 预期输出: done
