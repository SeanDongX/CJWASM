// w133a：单引号 CharLit 跨层迁移回归示例。
//
// cjc 1.0.5 语义（实测）：单引号单字符字面量 `'a'` 是 1 字符 String（非 Rune）；
// 隐式转 Rune 仅出现在三处惰性上下文且值为「直接 1 字符字面量」：
//   1) 带 Rune 标注的 let/var/const 初始化与结构体字段默认值；
//   2) 对 Rune 左值的再赋值；
//   3) 模式位置（match case / Option 载荷 / 枚举载荷）。
// 实参、返回、lambda 体、数组元素、构造器位置参数、元组注解解构均不转换。
// r 前缀字面量（r'a'）保持 Rune，与单引号 String 字面量可区分。

struct Tagged {
    let mark: Rune = 'M'    // 结构体字段默认值：隐式转换
}

enum Flag {
    | On(Rune)
    | Off
}

main() {
    // 1) 带 Rune 标注的初始化
    let a: Rune = 'A'
    println(UInt32(a))          // 65

    // 2a) var 初始化 + 对 Rune 左值再赋值
    var b: Rune = 'a'
    b = 'z'
    println(UInt32(b))          // 122

    // 3) 模式位置（match case 直接 / Option 载荷 / 枚举载荷）
    match (a) {
        case 'A' => println(1)
        case _ => println(0)
    }
    let o: Option<Rune> = Some(b)
    match (o) {
        case Some('z') => println(2)
        case _ => println(0)
    }
    let f = On(a)
    match (f) {
        case On('A') => println(3)
        case _ => println(0)
    }

    // 单引号字面量本身按 1 字符 String 使用
    let s = 'q'
    println(s)                  // q
    println(s.size)             // 1
    println(s + "r")            // qr
    println('a' < 'b')          // true

    // 双引号 1 字符串同族：同样隐式转 Rune
    let d: Rune = "D"
    println(UInt32(d))          // 68

    // r 前缀字面量保持 Rune
    let r: Rune = r'a'
    println(UInt32(r))          // 97

    // 转义字符与多字节 Unicode 字符仍是单字符
    let nl: Rune = '\n'
    println(UInt32(nl))         // 10
    let zh: Rune = '严'
    println(UInt32(zh))         // 20005

    // 结构体字段默认值上下文
    println(UInt32(Tagged().mark))   // 77

    // 末行确定性整数输出：20005 + 65 = 20070
    println(UInt32(zh) + UInt32(a))
    // 预期输出: 20070
}
