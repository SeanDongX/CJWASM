// w65d: std 容器 / StringBuilder / 打印语义回归
import std.collection.*
import std.sort.*

func show(a: ArrayList<Int64>, tag: String): Unit {
    print(tag + " [")
    var first = true
    for (x in a) {
        if (!first) { print(",") }
        print(x.toString())
        first = false
    }
    println("]")
}

main(): Int64 {
    // ArrayList：集合构造 / add(all:) / remove(at:) / contains / clone / toArray
    let a = ArrayList<Int64>([3, 1, 2])
    show(a, "init")
    a.add(all: [7, 8])
    show(a, "addall")
    println("removed=${a.remove(at: 0)} size=${a.size}")
    show(a, "after-remove")
    println("has2=${a.contains(2)} has99=${a.contains(99)}")
    let b = a.clone()
    b.add(100)
    println("clone ${a.size} ${b.size}")
    let arr = a.toArray()
    println("toArray ${arr.size} ${arr[0]} ${arr[arr.size - 1]}")
    a.sort()
    show(a, "sorted")
    let d = ArrayList<Int64>([10, 11, 12, 13])
    d.removeIf({ x: Int64 => x % 2 == 1 })
    show(d, "removeIf")
    let sl = d.slice(0..1)
    show(sl, "slice")

    // HashSet：构造 / add 返回 / contains / subsetOf / clone / toArray / removeIf / retain / clear
    let s = HashSet<Int64>([1, 2, 3])
    println("hsize=${s.size} add2=${s.add(2)} add4=${s.add(4)}")
    println("has3=${s.contains(3)} has9=${s.contains(9)}")
    println("subset=${s.subsetOf(HashSet<Int64>([1, 2, 3, 4]))} subset2=${s.subsetOf(HashSet<Int64>([1, 2]))}")
    s.remove(1)
    println("after-remove has1=${s.contains(1)} size=${s.size}")
    let t = s.clone()
    t.add(99)
    println("hclone ${s.size} ${t.size}")
    println("htoArray ${s.toArray().size}")
    let big = HashSet<Int64>([1, 2, 3, 4, 5, 6, 7, 8])
    big.removeIf({ x: Int64 => x % 2 == 0 })
    println("hremoveIf ${big.size}")
    big.retain(all: HashSet<Int64>([1, 3, 5, 7]))
    println("hretain ${big.size}")
    big.clear()
    println("hcleared ${big.size} empty=${big.isEmpty()}")

    // HashMap：get 返回 Option / clear
    let m = HashMap<String, Int64>()
    m["a"] = 1
    m["b"] = 2
    println("map get-b=${m.get("b")} get-z=${m.get("z")}")
    match (m.get("b")) {
        case Some(v) => println("matched ${v}")
        case None => println("matched none")
    }
    m.clear()
    println("map cleared ${m.size}")

    // Array：first / last / reverse / 切片视图 fill / iterator().count()
    let x = [5, 3, 8, 1]
    println("first=${x.first} last=${x.last}")
    let y = x.clone()
    y.reverse()
    println("reversed ${y[0]} ${y[1]} ${y[2]} ${y[3]}")
    let c = Array<Int64>(4, repeat: 7)
    c[0..2].fill(9)
    println("fill ${c[0]} ${c[1]} ${c[2]} ${c[3]}")
    println("count=${x.iterator().count()}")

    // StringBuilder：append 各类 / size 按 UTF-8 字节 / toString
    let sb = StringBuilder()
    sb.append("hello")
    sb.append(123)
    sb.append(r'!')
    sb.append(4.5)
    println("${sb.toString()} size=${sb.size}")
    let sb2 = StringBuilder("seed")
    sb2.append("-x")
    println("${sb2.toString()} ${sb2.size}")

    // 容器打印：ArrayList 与 Array<Option>
    println(ArrayList<Int64>([2, 1]))
    let os: Array<Option<Int64>> = [Some(1), None]
    println(os)
    return 0
    // 预期输出: 0
}
