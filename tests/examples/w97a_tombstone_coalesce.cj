// w97a 回归：HashSet.remove 后向簇重排（探测链）+ (opt ?? default) 接收者方法派发
import std.collection.*

main() {
  var acc: Int64 = 0

  // 碰撞链：cap=16 下 0/16/1 落在槽 0/1/2，删除 0 后 16 仍须可达。
  let s = HashSet<Int64>()
  s.add(0)
  s.add(16)
  s.add(1)
  s.remove(0)
  if (s.contains(16)) { acc = acc + 1 }
  if (s.contains(1)) { acc = acc + 2 }
  println("i64 size=${s.size} c16=${s.contains(16)} c1=${s.contains(1)}")

  // 字符串删除后其余元素保持可达，且迭代数一致。
  let h = HashSet<String>()
  h.add("a")
  h.add("b")
  h.add("c")
  h.remove("a")
  if (h.contains("b")) { acc = acc + 4 }
  if (h.contains("c")) { acc = acc + 8 }
  var it = 0
  for (x in h) { it = it + 1 }
  if (it == 2) { acc = acc + 16 }
  println("str size=${h.size} b=${h.contains("b")} c=${h.contains("c")} iter=${it}")

  // ?? 结果为接收者时的字符串方法派发：size 按字节、toRuneArray 按字符。
  let m = HashMap<String, String>()
  m["k"] = "first\nsecond\n"
  let runes = (m.get("k") ?? "").toRuneArray().size
  let upper = (m.get("k") ?? "").toAsciiUpper().size
  if (runes == 13) { acc = acc + 32 }
  if (upper == 13) { acc = acc + 64 }
  println("coalesce runes=${runes} upper=${upper}")

  let missing = m.get("nokey")
  let defRunes = (missing ?? "abc").toRuneArray().size
  if (defRunes == 3) { acc = acc + 128 }
  println("default runes=${defRunes} size=${(missing ?? "abc").size}")

  println(acc)
}
// 预期输出: 255
