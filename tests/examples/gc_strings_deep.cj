// GC 阶段 6（6b-1/6b-2/6b-3）：String 全 GC 化深度用例。
// 覆盖：Array<String> 字面量/构造(n,init)/零长/下标读写/for-in/size/first/last/
//       clone/concat；HashMap<String,String> put/get/keys/values/toArray；
//       HashSet<String> add/contains/toArray。
// --gc 与默认路径输出必须一致；main 返回整数校验和。
// 预期输出：32767
main(): Int64 {
    var r = 0

    // (1) Array<String> 字面量 + 下标 + 迭代 + size
    let a = ["alpha", "beta", "gamma"]
    if (a.size == 3) { r = r + 1 }
    if (a[0] == "alpha" && a[2] == "gamma") { r = r + 2 }
    var total = 0
    for (s in a) {
        total = total + s.size
    }
    if (total == 14) { r = r + 4 }

    // (2) first/last（Option<String> 可空 GC 串）
    let f = a.first ?? "none"
    let l = a.last ?? "none"
    if (f == "alpha") { r = r + 8 }
    if (l == "gamma") { r = r + 16 }

    // (3) 构造 Array<String>(n, init) + 元素写
    let b = Array<String>(3, "x")
    b[1] = "yy"
    if (b.size == 3) { r = r + 32 }
    if (b[1] == "yy" && b[0] == "x") { r = r + 64 }

    // (4) 零长构造
    let z = Array<String>()
    if (z.size == 0) { r = r + 128 }

    // (5) clone 独立副本 + concat
    let c = a.clone()
    c[0] = "uno"
    if (a[0] == "alpha" && c[0] == "uno") { r = r + 256 }
    let d = c.concat(["delta"])
    if (d.size == 4 && d[3] == "delta") { r = r + 512 }

    // (6) HashMap<String,String> keys/values/toArray
    let m = HashMap<String, String>()
    m["k1"] = "v1"
    m["k2"] = "v2"
    let ks = m.keys()
    let vs = m.values()
    if (ks.size == 2 && vs.size == 2) { r = r + 1024 }
    if (ks[0] == "k1" && vs[0] == "v1") { r = r + 2048 }
    let ta = m.toArray()
    if (ta.size == 2) { r = r + 4096 }

    // (7) HashSet<String> add/contains/toArray
    let hs = HashSet<String>()
    hs.add("red")
    hs.add("green")
    if (hs.contains("green")) { r = r + 8192 }
    let ha = hs.toArray()
    if (ha.size == 2) { r = r + 16384 }

    return r
}
