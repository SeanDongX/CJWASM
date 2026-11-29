// w95a: String 容器成员按内容判定（ArrayList/HashSet.contains/remove）+ HashSet<Int64> 跨扩容阈值正确性
import std.collection.*
main() {
  let list = ArrayList<String>()
  list.add("the")
  list.add("alpha")
  let cat = "t" + "he"
  let listHit = list.contains(cat)
  let listMiss = list.contains("beta")

  let hset = HashSet<String>()
  hset.add("the")
  hset.add("alpha")
  let setHit = hset.contains(cat)
  hset.remove(cat)
  let setRemoved = !hset.contains(cat)
  hset.add(cat)
  let setReadded = hset.contains(cat)

  let nums = HashSet<Int64>()
  var i = 0
  while (i < 100) {
    nums.add(i)
    i = i + 1
  }
  var missing = 0
  var j = 0
  while (j < 100) {
    if (!nums.contains(j)) {
      missing = missing + 1
    }
    j = j + 1
  }
  var iterated = 0
  for (n in nums) {
    iterated = iterated + 1
  }

  var score = 0
  if (listHit) {
    score = score + 1
  }
  if (!listMiss) {
    score = score + 1
  }
  if (setHit) {
    score = score + 1
  }
  if (setRemoved) {
    score = score + 1
  }
  if (setReadded) {
    score = score + 1
  }
  if (missing == 0) {
    score = score + 1
  }
  if (iterated == 100) {
    score = score + 1
  }
  if (nums.size == 100) {
    score = score + 1
  }
  println(score)
}
// 预期输出: 8
