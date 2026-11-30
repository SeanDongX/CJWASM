// w119b：块级作用域——if / while / for / match 臂内同名 let 遮蔽外层绑定，
// 块结束后外层变量保持原值（此前内层值会泄漏到块外）。
main() {
    let x = 1
    if (true) {
        let x = 2
        println(x)
    }
    println(x)
    let s = 0
    for (i in 0..2) {
        let s = i
        println(s)
    }
    println(s)
}
// 预期输出: 0
