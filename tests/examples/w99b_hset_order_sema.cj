// w99b（NFC4-5/NS16-19 正例）：HashSet<Int64>/<String> 迭代按插入序、删除后重插
// 复用原插入序槽位；Option 穷尽 match 与 `??` 合并行为与 cjc 一致。
import std.collection.*

func dumpInt(tag: String, s: HashSet<Int64>) {
  var out = tag + ":"
  for (x in s) {
    out = out + " " + x.toString()
  }
  println(out)
}

func dumpStr(tag: String, s: HashSet<String>) {
  var out = tag + ":"
  for (x in s) {
    out = out + " " + x
  }
  println(out)
}

main() {
  let n = HashSet<Int64>()
  n.add(5)
  n.add(1)
  n.add(3)
  dumpInt("base", n)
  n.remove(1)
  n.add(1)
  dumpInt("readd", n)
  n.add(9)
  n.add(0)
  let a = n.toArray()
  var s = "arr:"
  for (x in a) {
    s = s + " " + x.toString()
  }
  println(s)

  let w = HashSet<String>()
  w.add("delta")
  w.add("alpha")
  w.add("charlie")
  w.add("bravo")
  dumpStr("wbase", w)
  w.remove("charlie")
  w.add("charlie")
  dumpStr("wreadd", w)
  w.remove("delta")
  w.add("delta")
  dumpStr("wfirst", w)
  println("has=${w.contains("charlie")}")

  let o: Option<Int64> = Some(7)
  let r = match (o) {
    case Some(v) => v
    case None => -1
  }
  println("match=${r}")
  println("coal=${o ?? 0}")
  let e: Option<Int64> = None
  println("${e ?? 42}")
}
// 预期输出: 42
