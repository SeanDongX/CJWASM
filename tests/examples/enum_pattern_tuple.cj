// w56c 回归：枚举（简单/载荷/递归）、match 元组模式、元组解构、嵌套 Option。
// cjc 可编译；main 返回值同时覆盖各修复点。

enum Color { Red | Green | Blue }

enum Shape {
    | Circle(Int64)
    | Rect(Int64, Int64)
    | Empty
}

enum Expr {
    | Lit(Int64)
    | Add(Expr, Expr)
    | Mul(Expr, Expr)
}

func eval(e: Expr): Int64 {
    match (e) {
        case Lit(n) => n
        case Add(a, b) => eval(a) + eval(b)
        case Mul(a, b) => eval(a) * eval(b)
    }
}

func shapeArea(s: Shape): Int64 {
    match (s) {
        case Circle(r) => 3 * r * r
        case Rect(w, h) => w * h
        case Empty => 0
    }
}

func colorCode(c: Color): Int64 {
    match (c) {
        case Red => 1
        case Green => 2
        case Blue => 3
    }
}

main(): Int64 {
    // 简单枚举：各构造器判别值不同（check 项应为 0）
    let color_check = (colorCode(Color.Red) - 1) + (colorCode(Color.Green) - 2) + (colorCode(Color.Blue) - 3)

    // 带载荷枚举（单载荷 / 多载荷 / 无载荷）
    let area_check = (shapeArea(Shape.Circle(2)) - 12) + (shapeArea(Shape.Rect(3, 4)) - 12) + shapeArea(Shape.Empty)

    // 递归枚举
    let t = Expr.Add(Expr.Lit(2), Expr.Mul(Expr.Lit(3), Expr.Lit(4)))
    let ev = eval(t)

    // match 元组模式（字面量 + 绑定）
    let pair = (1, 5)
    let r = match (pair) {
        case (1, s) => s
        case (_, s) => s
    }

    // 元组解构（含嵌套）
    let (a, b) = (3, 4)
    let nested = ((1, 2), (3, 4))
    let ((p, q), (r2, s2)) = nested

    // 嵌套 Option：?? 结果为内层 Option
    let nopt: Option<Option<Int64>> = Some(Some(7))
    let nn: Option<Int64> = None
    let x = nopt ?? (nn ?? -9)
    let y = (nopt ?? None) ?? -99
    println(nopt)   // Some(Some(7))
    println(x)      // Some(7)

    // 综合校验：各 check 项应为 0（若判别值/解构/嵌套 Option 出错则非 0）
    let check = color_check + area_check + (ev - 14) + (r - 5)
        + ((a + b) - 7) + ((p + q + r2 + s2) - 10) + ((x ?? 0) - 7) + (y - 7)
    println(check)

    return colorCode(Color.Green) + shapeArea(Shape.Circle(2)) + shapeArea(Shape.Rect(3, 4))
        + ev + r + (a + b) + (p + q + r2 + s2) + (x ?? 0) + y  // 预期输出: 76
}
