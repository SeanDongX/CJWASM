// w90a: Array / Range / Tuple 结构相等（逐元素 / 逐字段），Assert.equals 深比较基础。
// 此前 Array/Tuple 仅在同静态类型具体化时走值比较，Range 完全无结构化==，
// 使 checked 模式下 `Assert.equals(rangeA, rangeB)` 因指针比较恒不等误 trap。
main() {
    let a = [1, 2, 3]
    let b = [1, 2, 3]
    let c = [1, 2, 4]
    println(a == b)
    println(a == c)
    let r1 = 1..10:2
    let r2 = 1..10:2
    let r3 = 1..9:2
    println(r1 == r2)
    println(r1 == r3)
    let t1 = (1, 2)
    let t2 = (1, 2)
    println(t1 == t2)
}
// 预期输出: true
