//! w94b 回归测试：sema 四误接受（NS6 无限泛型实例化 / NS7 数组不变性 /
//! NS8 泛型调用点约束 / NS9 HashMap 键 Hashable）。

use super::validate_program;

fn parse(source: &str) -> crate::ast::Program {
    crate::pipeline::parse_source_ast(source).expect("语法解析应成功")
}

fn messages(program: &crate::ast::Program) -> Vec<String> {
    match validate_program(program) {
        Ok(()) => Vec::new(),
        Err(errs) => errs.into_iter().map(|e| e.message).collect(),
    }
}

fn has(errs: &[String], needle: &str) -> bool {
    errs.iter().any(|m| m.contains(needle))
}

/// NS6：`f<T>` 体内 `f<Array<T>>` 自递归构成无穷实例化；恒等/具体类型自递归合法。
#[test]
fn w94b_ns6_infinite_generic_instantiation() {
    let bad = parse(
        "func f<T>(x: T): Int64 {\n    return f<Array<T>>([x])\n}\n\
         main() { println(f<Int64>(1)) }\n",
    );
    let errs = messages(&bad);
    assert!(
        has(&errs, "无穷实例化"),
        "f<Array<T>> 自递归应被判为无穷实例化: {:?}",
        errs
    );

    // 间接环（f<Array<T>> → g<U> → f<U>）同样无穷。
    let indirect = parse(
        "func f<T>(x: T): Int64 {\n    return g<Array<T>>([x])\n}\n\
         func g<U>(y: U): Int64 {\n    return f<U>(y)\n}\n\
         main() { println(f<Int64>(1)) }\n",
    );
    assert!(
        has(&messages(&indirect), "无穷实例化"),
        "间接增长环也应报无穷实例化"
    );

    // 恒等自递归与具体类型实参自递归是有限实例集合，不得误报。
    let ok = parse(
        "func f<T>(x: T, n: Int64): Int64 {\n    if (n <= 0) { return 0 }\n    return f<T>(x, n - 1)\n}\n\
         func g<T>(x: T, n: Int64): Int64 {\n    if (n <= 0) { return 1 }\n    return g<Int64>(1, n - 1)\n}\n\
         main() { println(f<Int64>(1, 2)) }\n",
    );
    assert!(
        !has(&messages(&ok), "无穷实例化"),
        "恒等/具体类型自递归不应报无穷实例化: {:?}",
        messages(&ok)
    );
}

/// NS7：`Array<B>` 变量不能赋给 `Array<A>`（B <: A，数组不变）；同元素类型与
/// 数组字面量（逐元素适配）合法。
#[test]
fn w94b_ns7_array_invariance() {
    let bad = parse(
        "open class A {\n    init() {}\n}\n\
         class B <: A {\n    init() {}\n}\n\
         main() {\n    let bs: Array<B> = [B()]\n    let as_: Array<A> = bs\n    println(as_.size)\n}\n",
    );
    let errs = messages(&bad);
    assert!(
        has(&errs, "类型不匹配"),
        "Array<B> 赋给 Array<A> 应被拒绝: {:?}",
        errs
    );

    let ok = parse(
        "open class A {\n    init() {}\n}\n\
         class B <: A {\n    init() {}\n}\n\
         main() {\n    let bs: Array<B> = [B()]\n    let bs2: Array<B> = bs\n    let as_: Array<A> = [B()]\n    println(bs2.size + as_.size)\n}\n",
    );
    assert!(
        !has(&messages(&ok), "变量初始化类型不匹配"),
        "同元素数组与数组字面量子类型适配应放行: {:?}",
        messages(&ok)
    );

    // 实参位置同样是不变型：`take(bs)`（bs: Array<B> → Array<A> 形参）应拒绝。
    let arg_bad = parse(
        "open class A {\n    init() {}\n}\n\
         class B <: A {\n    init() {}\n}\n\
         func take(a: Array<A>): Int64 {\n    return a.size\n}\n\
         main() {\n    let bs: Array<B> = [B()]\n    println(take(bs))\n}\n",
    );
    assert!(
        has(&messages(&arg_bad), "数组不变型"),
        "Array<B> 实参传给 Array<A> 形参应被拒绝: {:?}",
        messages(&arg_bad)
    );
}

/// NS8：调用点类型实参不满足 `where T <: Comparable<T>` 应拒绝；满足时放行。
#[test]
fn w94b_ns8_generic_call_constraint() {
    let bad = parse(
        "class NC {\n    let v: Int64\n    init(v: Int64) { this.v = v }\n}\n\
         func mx<T>(a: T, b: T): T where T <: Comparable<T> {\n    if (a <= b) { return b }\n    return a\n}\n\
         main() {\n    let r = mx(NC(1), NC(2))\n    println(\"x\")\n}\n",
    );
    let errs = messages(&bad);
    assert!(
        has(&errs, "不满足约束"),
        "NC 未实现 Comparable 应被拒绝: {:?}",
        errs
    );

    let ok = parse(
        "func mx<T>(a: T, b: T): T where T <: Comparable<T> {\n    if (a <= b) { return b }\n    return a\n}\n\
         main() {\n    println(mx(1, 2))\n    println(mx(\"ab\", \"cd\"))\n}\n",
    );
    assert!(
        !has(&messages(&ok), "不满足约束"),
        "Int64/String 满足 Comparable，不应误报: {:?}",
        messages(&ok)
    );
}

/// NS9：容器（HashMap/ArrayList/Array 等）未实现 Hashable，不能作 HashMap 键 /
/// HashSet 元素；标量与 Option<标量> 键合法。
#[test]
fn w94b_ns9_hashable_container_keys() {
    let bad = parse(
        "import std.collection.*\n\
         main() {\n    let outer = HashMap<HashMap<Int64, Int64>, Int64>()\n    println(outer.size)\n}\n",
    );
    let errs = messages(&bad);
    assert!(
        has(&errs, "Hashable"),
        "HashMap 作 HashMap 键应被拒绝: {:?}",
        errs
    );

    let bad_set = parse(
        "import std.collection.*\n\
         main() {\n    let s = HashSet<ArrayList<Int64>>()\n    println(s.size)\n}\n",
    );
    assert!(
        has(&messages(&bad_set), "Hashable"),
        "ArrayList 作 HashSet 元素应被拒绝"
    );

    let ok = parse(
        "import std.collection.*\n\
         main() {\n    let a = HashMap<String, Int64>()\n    let b = HashMap<Int64, Int64>()\n    let c = HashMap<Option<Int64>, Int64>()\n    let d = HashSet<String>()\n    println(a.size + b.size + c.size + d.size)\n}\n",
    );
    assert!(
        !has(&messages(&ok), "Hashable"),
        "String/Int64/Option<Int64> 键应放行: {:?}",
        messages(&ok)
    );
}

/// w95b(NS10)：泛型类型使用处的类型实参个数须与形参一致。
/// `ArrayList<Int64, Int64>`（构造调用与显式标注两处）应被拒绝，正确个数放行。
#[test]
fn w95b_ns10_generic_type_arg_count() {
    let bad_call = parse(
        "import std.collection.*\n\
         main() {\n    let a = ArrayList<Int64, Int64>()\n    println(a.size)\n}\n",
    );
    assert!(
        has(&messages(&bad_call), "实参个数"),
        "ArrayList<Int64, Int64>() 应被拒绝: {:?}",
        messages(&bad_call)
    );

    let bad_ann = parse(
        "import std.collection.*\n\
         main() {\n    let a: HashMap<Int64> = HashMap<Int64>()\n    println(a.size)\n}\n",
    );
    assert!(
        has(&messages(&bad_ann), "实参个数"),
        "HashMap<Int64> 标注应被拒绝: {:?}",
        messages(&bad_ann)
    );

    let ok = parse(
        "import std.collection.*\n\
         main() {\n    let a = ArrayList<Int64>()\n    let m = HashMap<String, Int64>()\n    let s = HashSet<Int64>()\n    println(a.size + m.size + s.size)\n}\n",
    );
    assert!(
        !has(&messages(&ok), "实参个数"),
        "正确个数的预置泛型容器应放行: {:?}",
        messages(&ok)
    );
}
