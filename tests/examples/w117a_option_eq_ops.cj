// w117a_option_eq_ops: Option 与裸值 ==/!= 的隐式 Some 包裹语义（含嵌套 Option）+ println(Option) 合法
main() {
    let o: Option<Int64> = Some(3)
    let n: Option<Int64> = None
    let s: Option<String> = Some("hi")
    let oo: Option<Option<Int64>> = Some(Some(3))
    var hits = 0
    if (o == 3) { hits += 1 }
    if (o != 4) { hits += 1 }
    if (n == 3) { hits += 0 } else { hits += 1 }
    if (s == "hi") { hits += 1 }
    if (oo == 3) { hits += 1 }
    if (oo == Some(3)) { hits += 1 }
    println(o)
    println(hits)
}
// 预期输出: 6
