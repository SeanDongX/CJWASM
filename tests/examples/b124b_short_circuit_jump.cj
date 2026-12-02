// w124b：短路 || 右操作数允许 break（A.2.5(3)），左值恒真时不触发 break
main() {
    var result = false
    var cnt = 0
    for (x in [1, 3]) {
        cnt = cnt + 1
        result = x != 2 || break
    }
    if (result) {
        cnt = cnt + 10
    }
    println(cnt)
}
// 预期输出: 12
