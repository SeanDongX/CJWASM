// w96a: ArrayList.remove(Range) 区间删除 + HashSet<String> 插入序迭代/toArray/clone
import std.collection.*

func sameOrder(actual: ArrayList<String>, expect: Array<String>): Bool {
  if (actual.size != expect.size) { return false }
  var i = 0
  while (i < expect.size) {
    if (actual[i] != expect[i]) { return false }
    i = i + 1
  }
  return true
}

main() {
  var score = 0

  // NF21：区间删除（cjc 语义：删除区间内元素，其余保持顺序，返回 Unit）。
  let a = ArrayList<Int64>()
  a.add(10)
  a.add(20)
  a.add(30)
  a.add(40)
  a.remove(1..3)
  if (a.size == 2 && a[0] == 10 && a[1] == 40) { score = score + 1 }

  let b = ArrayList<Int64>()
  for (i in 1..=5) { b.add(i) }
  b.remove(1..=3)
  if (b.size == 2 && b[0] == 1 && b[1] == 5) { score = score + 1 }

  let r: Range<Int64> = 2..4
  let c = ArrayList<Int64>()
  for (i in 1..=6) { c.add(i * 10) }
  c.remove(r)
  if (c.size == 4 && c[2] == 50 && c[3] == 60) { score = score + 1 }

  let d = ArrayList<Int64>()
  d.add(7)
  d.add(8)
  d.add(9)
  d.remove(1..1)
  if (d.size == 3) { score = score + 1 }

  // NF22：HashSet<String> 迭代 / toArray / clone 均为插入序。
  let s = HashSet<String>()
  for (w in ["delta", "alpha", "charlie", "bravo"]) {
    s.add(w)
  }
  s.remove("alpha")
  let expect: Array<String> = ["delta", "charlie", "bravo"]
  var iterList = ArrayList<String>()
  for (x in s) { iterList.add(x) }
  if (sameOrder(iterList, expect)) { score = score + 1 }

  let arr = s.toArray()
  var okArr = arr.size == 3 && arr[0] == "delta" && arr[1] == "charlie" && arr[2] == "bravo"
  if (okArr) { score = score + 1 }

  var cloneList = ArrayList<String>()
  for (x in s.clone()) { cloneList.add(x) }
  if (sameOrder(cloneList, expect)) { score = score + 1 }

  // 复制构造保持源集合的插入序。
  var copyList = ArrayList<String>()
  for (x in HashSet<String>(s)) { copyList.add(x) }
  if (sameOrder(copyList, expect)) { score = score + 1 }

  // clear 后重加同内容不产生重复，顺序为清空后插入序。
  let cl = HashSet<String>()
  cl.add("p")
  cl.add("q")
  cl.clear()
  cl.add("r")
  cl.add("p")
  let clArr = cl.toArray()
  if (clArr.size == 2 && clArr[0] == "r" && clArr[1] == "p") { score = score + 1 }

  // 跨扩容阈值仍保持插入序。
  let g = HashSet<String>()
  var i = 0
  while (i < 40) {
    g.add("k" + "${i}")
    i = i + 1
  }
  var ordered = true
  var expectIdx = 0
  for (x in g) {
    let want = "k" + "${expectIdx}"
    if (x != want) { ordered = false }
    expectIdx = expectIdx + 1
  }
  if (ordered && expectIdx == 40) { score = score + 1 }

  println(score)
}
// 预期输出: 10
