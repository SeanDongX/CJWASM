// w129b：完全分组导入（多条 import 合并为 {a, b} 形式，点分项完整保留）
import {std.collection.ArrayList, std.collection.HashMap}

main() {
    let a = ArrayList<Int64>()
    a.add(3)
    let m = HashMap<String, Int64>()
    m["k"] = a[0] * 2
    println(m["k"])
}
// 预期输出: 6
