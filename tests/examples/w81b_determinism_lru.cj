// w81b: R4 确定性回归 —— 泛型递归 Node<K,V> + HashMap<K,Node> 的 LRU（同源多次编译
//       必产出同一 wasm；此前字段偏移随 HashMap 迭代序在 12/16 与 16/20 间漂移）
import std.collection.*

class Node<K, V> {
    let key: K
    var value: V
    var prev: Option<Node<K, V>> = None
    var next: Option<Node<K, V>> = None
    init(k: K, v: V) {
        key = k
        value = v
    }
}

class LruCache<K, V> where K <: Hashable & Equatable<K> & ToString {
    let cap: Int64
    let map: HashMap<K, Node<K, V>>
    var head: Option<Node<K, V>> = None
    var tail: Option<Node<K, V>> = None
    var hits: Int64 = 0

    init(capacity: Int64) {
        cap = capacity
        map = HashMap<K, Node<K, V>>()
    }

    func unlink(n: Node<K, V>): Unit {
        match (n.prev) {
            case Some(p) => p.next = n.next
            case None => head = n.next
        }
        match (n.next) {
            case Some(q) => q.prev = n.prev
            case None => tail = n.prev
        }
        n.prev = None
        n.next = None
    }

    func pushFront(n: Node<K, V>): Unit {
        n.prev = None
        n.next = head
        match (head) {
            case Some(h) => h.prev = Some(n)
            case None => tail = Some(n)
        }
        head = Some(n)
    }

    func get(k: K): Option<V> {
        match (map.get(k)) {
            case Some(n) =>
                hits = hits + 1
                return Some(n.value)
            case None => return None
        }
    }

    func put(k: K, v: V): Unit {
        match (map.get(k)) {
            case Some(n) => n.value = v
            case None =>
                let n = Node<K, V>(k, v)
                pushFront(n)
                map[k] = n
                if (map.size > cap) {
                    let old = tail.getOrThrow()
                    unlink(old)
                    map.remove(old.key)
                }
        }
    }

    func size(): Int64 {
        return map.size
    }

    func order(): String {
        let sb = StringBuilder()
        var cur = head
        while (true) {
            match (cur) {
                case Some(n) =>
                    sb.append("${n.key},")
                    cur = n.next
                case None => return sb.toString()
            }
        }
        return sb.toString()
    }
}

main() {
    let c = LruCache<String, Int64>(3)
    println("size=${c.size()}")
    c.put("a", 1)
    println("order=${c.order()}")
    let o = c.get("a")
    println("get=${o.getOrThrow()}")
    println(c.hits)
}
// 预期输出: 1
