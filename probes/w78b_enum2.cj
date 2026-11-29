main(): Int64 {
    let arr = ["x", "y", "z"]
    let it = arr.iterator().enumerate()
    while (let Some((i, x)) <- it.next()) {
        println("${i}:${x}")
    }
    let arr2 = [10, 20, 30, 40]
    var it2 = arr2.iterator().enumerate()
    var total = 0
    while (let Some((i, v)) <- it2.next()) {
        total = total + i * v
    }
    println(total)
    return 0
}
