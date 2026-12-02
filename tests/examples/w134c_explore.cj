// w134c：探底 LII 回归示例（const 求值 / struct 可变性传播 / Array 切片与相等）
// 覆盖 batch-134 w134c 修复面：
// - const 常量表达式：if 表达式、字符串拼接、常量算术合法；Array 字面量非法（探针负例）
// - struct 值语义：var 绑定可经嵌套 struct 字段写入；class 引用路径不受绑定可变性限制
// - Array 切片：切片视图头的 == 内容比较、Range 变量作为切片下标（含端/开区间）
// 预期输出: 15
const S: String = "ab" + "cd"

main() {
    // const 上下文的常量折叠（cjc 1.0.5：if 常量条件、字符串拼接均为常量表达式）
    const V: Int64 = if (3 > 2) { 10 } else { 20 }
    const N: Int64 = V + 5
    println(V)          // 10
    println(S)          // abcd

    // struct 值语义：var 绑定允许嵌套 struct 字段写入
    var o = Outer()
    o.i.x = 7
    println(o.i.x)      // 7

    // class 引用路径：let 绑定的 struct 字段仍可写入其引用的 class 对象
    let holder = Holder()
    holder.c.x = 3
    println(holder.c.x) // 3

    // Array == 按内容比较（含切片视图）
    let a = [1, 2, 3, 4]
    let s = a[1..3]
    println(s == [2, 3])        // true
    println(a[..2] == [1, 2])   // true

    // Range 变量作为切片下标
    let r = 1..4
    let t = a[r]
    println(t.size)             // 3
    println(t[0])               // 2

    println(N)                  // 15
}

struct Inner {
    var x: Int64 = 0
}

struct Outer {
    var i: Inner = Inner()
}

class C {
    var x: Int64 = 0
}

struct Holder {
    let c: C = C()
}
