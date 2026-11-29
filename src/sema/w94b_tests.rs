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

/// w98c(NS12 推广)：泛型自由函数与泛型类方法体内，无约束类型参数上的算术
/// 运算被拒绝；上界声明了运算符或参数为具体类型时放行。
#[test]
fn w98c_ns12_generic_arithmetic_generalized() {
    let bad_fn = parse(
        "func f<T>(x: T): T {\n    return x + x\n}\n\
         main() { println(f(1)) }\n",
    );
    assert!(
        has(&messages(&bad_fn), "invalid binary operator"),
        "泛型自由函数体内无约束 T 的 + 应被拒绝: {:?}",
        messages(&bad_fn)
    );

    let bad_method = parse(
        "class C<T> {\n    init() {}\n    func twice(x: T): T {\n        return x + x\n    }\n}\n\
         main() { println(\"x\") }\n",
    );
    assert!(
        has(&messages(&bad_method), "invalid binary operator"),
        "泛型类方法体内无约束 T 的 + 应被拒绝: {:?}",
        messages(&bad_method)
    );

    let bad_iface = parse(
        "interface I<T> where T <: ToString {\n    func bad(x: T): T {\n        return x + x\n    }\n}\n\
         main() { println(\"x\") }\n",
    );
    assert!(
        has(&messages(&bad_iface), "invalid binary operator"),
        "上界未声明 + 的接口默认体应被拒绝: {:?}",
        messages(&bad_iface)
    );

    let ok = parse(
        "interface Addable<T> {\n    operator func +(rhs: T): T\n}\n\
         func f<T>(x: T) where T <: Addable<T> {\n    let y = x + x\n}\n\
         func g(x: Int64): Int64 {\n    return x + x\n}\n\
         main() { println(g(2)) }\n",
    );
    assert!(
        !has(&messages(&ok), "invalid binary operator"),
        "上界声明 + 或具体类型参数不应误报: {:?}",
        messages(&ok)
    );
}

/// w98c(NS9 推广)：用户自定义 class/struct 未实现 Hashable 与 Equatable<自身>
/// 时不能作 HashMap 键 / HashSet 元素；已实现者与泛型用户类型放行。
#[test]
fn w98c_ns9_user_key_hashable() {
    let bad_struct = parse(
        "import std.collection.*\n\
         struct S {\n    let v: Int64\n    init(v: Int64) { this.v = v }\n}\n\
         main() {\n    let m = HashMap<S, Int64>()\n    println(m.size)\n}\n",
    );
    assert!(
        has(&messages(&bad_struct), "Hashable"),
        "未实现 Hashable 的 struct 作键应被拒绝: {:?}",
        messages(&bad_struct)
    );

    let bad_hash_only = parse(
        "import std.collection.*\n\
         class S <: Hashable {\n    init() {}\n    public func hashCode(): Int64 { return 1 }\n}\n\
         main() {\n    let m = HashMap<S, Int64>()\n    println(m.size)\n}\n",
    );
    assert!(
        has(&messages(&bad_hash_only), "Hashable"),
        "仅实现 Hashable（缺 Equatable）的 class 作键应被拒绝: {:?}",
        messages(&bad_hash_only)
    );

    let ok_struct = parse(
        "import std.collection.*\n\
         struct S <: Hashable & Equatable<S> {\n    let v: Int64\n    init(v: Int64) { this.v = v }\n\
        public func hashCode(): Int64 { return v }\n    public operator func ==(o: S): Bool { return v == o.v }\n}\n\
         main() {\n    let m = HashMap<S, Int64>()\n    println(m.size)\n}\n",
    );
    assert!(
        !has(&messages(&ok_struct), "Hashable"),
        "显式实现 Hashable/Equatable 的 struct 不应误报: {:?}",
        messages(&ok_struct)
    );

    let ok_enum = parse(
        "import std.collection.*\n\
         enum E <: Hashable & Equatable<E> {\n    | A\n    | B\n\
        public func hashCode(): Int64 { return 1 }\n    public operator func ==(o: E): Bool { return true }\n}\n\
         main() {\n    let m = HashMap<E, Int64>()\n    println(m.size)\n}\n",
    );
    assert!(
        !has(&messages(&ok_enum), "Hashable"),
        "显式实现 Hashable/Equatable 的 enum 不应误报: {:?}",
        messages(&ok_enum)
    );

    let ok_generic = parse(
        "import std.collection.*\n\
         struct K<T> <: Hashable & Equatable<K<T>> where T <: Hashable & Equatable<T> {\n\
            let v: T\n    init(v: T) { this.v = v }\n}\n\
         main() {\n    let m = HashMap<K<Int64>, Int64>()\n    println(m.size)\n}\n",
    );
    assert!(
        !has(&messages(&ok_generic), "Hashable"),
        "泛型用户键保守放行: {:?}",
        messages(&ok_generic)
    );
}

/// w98c(NS8 推广)：本地 struct/enum 实际类型未实现 `where` 上界时拒绝；通过
/// `<: I` / extend / 接口继承实现时放行。
#[test]
fn w98c_ns8_struct_enum_call_constraint() {
    let bad_struct = parse(
        "interface I {\n    func f(): Int64\n}\n\
         struct S {\n    let n: Int64\n    init(n: Int64) { this.n = n }\n}\n\
         func g<T>(x: T): Int64 where T <: I {\n    return 0\n}\n\
         main() { println(g(S(1))) }\n",
    );
    assert!(
        has(&messages(&bad_struct), "不满足约束"),
        "未实现 I 的 struct 作约束实参应被拒绝: {:?}",
        messages(&bad_struct)
    );

    let bad_enum = parse(
        "interface I {\n    func f(): Int64\n}\n\
         enum E {\n    | A\n    | B\n}\n\
         func g<T>(x: T): Int64 where T <: I {\n    return 0\n}\n\
         main() {\n    let e: E = A\n    println(g(e))\n}\n",
    );
    assert!(
        has(&messages(&bad_enum), "不满足约束"),
        "未实现 I 的 enum 作约束实参应被拒绝: {:?}",
        messages(&bad_enum)
    );

    let ok_direct = parse(
        "interface I {\n    func f(): Int64\n}\n\
         struct S <: I {\n    let n: Int64\n    init(n: Int64) { this.n = n }\n\
        public func f(): Int64 { return n }\n}\n\
         func g<T>(x: T): Int64 where T <: I {\n    return 0\n}\n\
         main() { println(g(S(1))) }\n",
    );
    assert!(
        !has(&messages(&ok_direct), "不满足约束"),
        "`<: I` 实现的 struct 不应误报: {:?}",
        messages(&ok_direct)
    );

    let ok_extend_parent = parse(
        "interface I {\n    func f(): Int64\n}\n\
         interface J <: I {\n}\n\
         struct S {\n    let n: Int64\n    init(n: Int64) { this.n = n }\n}\n\
         extend S <: J {\n    public func f(): Int64 { return n }\n}\n\
         func g<T>(x: T): Int64 where T <: I {\n    return 0\n}\n\
         main() { println(g(S(1))) }\n",
    );
    assert!(
        !has(&messages(&ok_extend_parent), "不满足约束"),
        "经子接口 J <: I 间接实现的 struct 不应误报: {:?}",
        messages(&ok_extend_parent)
    );

    let ok_tostring = parse(
        "struct S {\n    let n: Int64\n    init(n: Int64) { this.n = n }\n}\n\
         func g<T>(x: T): String where T <: ToString {\n    return \"x\"\n}\n\
         main() { println(g(S(1))) }\n",
    );
    assert!(
        !has(&messages(&ok_tostring), "不满足约束"),
        "struct 自动实现 ToString，不应误报: {:?}",
        messages(&ok_tostring)
    );
}
