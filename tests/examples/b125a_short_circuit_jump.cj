// w125a: 短路逻辑右操作数为跳转表达式（break/continue/return/throw）的运行期语义回归。
// 旧实现把 jump 右操作数当分支值降低为 Nop（跳转被静默丢弃）；本示例覆盖
// || / && × break/continue/return/throw 在数组、Range、try-catch、Unit 返回中的行为。
var g = 0

func retForm(xs: Array<Int64>): Int64 {
    var cnt = 0
    for (x in xs) {
        cnt = cnt + 1
        var r = x != 2 || return cnt
    }
    return 100
}

func unitRetForm(): Unit {
    for (x in [1, 2, 3]) {
        g = g + 1
        var r = x != 2 || return
        g = g + 10
    }
}

main() {
    var s = 0
    // || break：x==2 时退出，cnt=2
    var cnt = 0
    for (x in [1, 2, 3]) {
        cnt = cnt + 1
        var r = x != 2 || break
    }
    s = s * 10 + cnt
    // && break：x==2 时退出，cnt=2
    cnt = 0
    for (x in [1, 2, 3]) {
        cnt = cnt + 1
        var r = x == 2 && break
    }
    s = s * 10 + cnt
    // || continue：cnt=3，seen=2
    cnt = 0
    var seen = 0
    for (x in [1, 2, 3]) {
        cnt = cnt + 1
        var r = x != 2 || continue
        seen = seen + 1
    }
    s = s * 10 + cnt
    s = s * 10 + seen
    // && continue：seen=2
    cnt = 0
    seen = 0
    for (x in [1, 2, 3]) {
        cnt = cnt + 1
        var r = x == 2 && continue
        seen = seen + 1
    }
    s = s * 10 + seen
    // || return / && return：返回 2
    s = s * 10 + retForm([1, 2, 3])
    // Range for-in 的 continue 必须补步进（否则死循环）：cnt=5
    cnt = 0
    for (i in 0..5) {
        cnt = cnt + 1
        var r = i != 2 || continue
    }
    s = s * 10 + cnt
    // throw 右操作数：第二个元素触发异常并被捕获
    var caught = 0
    try {
        for (x in [1, 2, 3]) {
            var r = x != 2 || throw Exception("boom")
        }
    } catch (e: Exception) {
        caught = 1
    }
    s = s * 10 + caught
    // 无值 return（表达式上下文 + 换行赋值语句）：g=12
    g = 0
    unitRetForm()
    s = s * 10 + g
    println(s)
}
// 预期输出: 223222522
