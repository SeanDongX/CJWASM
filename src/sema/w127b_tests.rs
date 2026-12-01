//! w127b 回归测试：泛型约束违例的拒收。
//!
//! - 泛型调用点：显式类型实参代入形参后与实参容器元素类型不一致应拒收
//!   （`sort<Int64>(ArrayList<String>)`、`f<String>(ArrayList<Int64>)`）；
//! - 接口实现完整性：声明 `<: Comparable<T>` 而未提供 `compare` 的类型应拒收
//!   （cjc 1.0.5 在类型定义处报 "unimplemented interface function compare"）。
//!
//! 每项同时给出相邻合法形态，确保收紧只拒绝负例而不误伤正例。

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

// ─── 泛型调用点：容器元素类型核验 ─────────────────────────────────────────

#[test]
fn w127b_sort_arraylist_element_mismatch_rejected() {
    let src = "import std.collection.*\n\
        import std.sort.*\n\
        main(): Unit {\n\
        \x20   let a = ArrayList<String>()\n\
        \x20   a.add(\"x\")\n\
        \x20   sort<Int64>(a)\n\
        }\n";
    let errs = messages(&parse(src));
    assert!(
        has(&errs, "显式类型实参 Int64 与容器元素类型 String 不匹配"),
        "sort<Int64>(ArrayList<String>) 应被拒绝: {:?}",
        errs
    );
}

#[test]
fn w127b_sort_arraylist_element_match_ok() {
    let src = "import std.collection.*\n\
        import std.sort.*\n\
        main(): Unit {\n\
        \x20   let a = ArrayList<Int64>()\n\
        \x20   a.add(1)\n\
        \x20   sort<Int64>(a)\n\
        }\n";
    let errs = messages(&parse(src));
    assert!(
        !has(&errs, "容器元素类型"),
        "sort<Int64>(ArrayList<Int64>) 不应误报: {:?}",
        errs
    );
}

#[test]
fn w127b_sort_array_element_mismatch_rejected() {
    let src = "import std.sort.*\n\
        main(): Unit {\n\
        \x20   let a: Array<String> = [\"b\"]\n\
        \x20   sort<Int64>(a)\n\
        }\n";
    let errs = messages(&parse(src));
    assert!(
        has(&errs, "显式类型实参 Int64 与容器元素类型 String 不匹配"),
        "sort<Int64>(Array<String>) 应被拒绝: {:?}",
        errs
    );
}

#[test]
fn w127b_sort_type_param_forwarding_ok() {
    // 泛型函数内转发：元素类型与显式类型实参同为 T，不应误报。
    let src = "import std.collection.*\n\
        import std.sort.*\n\
        func f<T>(xs: ArrayList<T>): Unit { sort<T>(xs) }\n\
        main(): Unit {}\n";
    let errs = messages(&parse(src));
    assert!(
        !has(&errs, "容器元素类型"),
        "泛型转发 sort<T>(ArrayList<T>) 不应误报: {:?}",
        errs
    );
}

#[test]
fn w127b_free_func_explicit_type_arg_mismatch_rejected() {
    let src = "import std.collection.*\n\
        func f<T>(xs: ArrayList<T>): Unit { }\n\
        main(): Unit {\n\
        \x20   let a = ArrayList<Int64>()\n\
        \x20   f<String>(a)\n\
        }\n";
    let errs = messages(&parse(src));
    assert!(
        has(&errs, "显式类型实参"),
        "f<String>(ArrayList<Int64>) 应被拒绝: {:?}",
        errs
    );
}

#[test]
fn w127b_free_func_explicit_type_arg_match_ok() {
    let src = "import std.collection.*\n\
        func f<T>(xs: ArrayList<T>): Unit { }\n\
        main(): Unit {\n\
        \x20   let a = ArrayList<Int64>()\n\
        \x20   f<Int64>(a)\n\
        }\n";
    let errs = messages(&parse(src));
    assert!(
        !has(&errs, "显式类型实参"),
        "f<Int64>(ArrayList<Int64>) 不应误报: {:?}",
        errs
    );
}

// ─── 接口实现完整性：Comparable.compare ─────────────────────────────────

#[test]
fn w127b_comparable_class_missing_compare_rejected() {
    let src = "class Foo <: Comparable<Foo> {\n\
        \x20   public func hi(): Int64 { 1 }\n\
        }\n\
        main(): Unit { }\n";
    let errs = messages(&parse(src));
    assert!(
        has(&errs, "未正确实现接口方法 'compare'"),
        "class Foo <: Comparable<Foo> 缺 compare 应被拒绝: {:?}",
        errs
    );
}

#[test]
fn w127b_comparable_class_with_compare_ok() {
    let src = "class Foo <: Comparable<Foo> {\n\
        \x20   public func compare(o: Foo): Ordering { Ordering.EQ }\n\
        }\n\
        main(): Unit { }\n";
    let errs = messages(&parse(src));
    assert!(
        !has(&errs, "未正确实现接口方法 'compare'"),
        "提供 compare 的 class 不应误报: {:?}",
        errs
    );
}

#[test]
fn w127b_comparable_struct_missing_compare_rejected() {
    let src = "struct S <: Comparable<S> {\n\
        \x20   S(let v: Int64) {}\n\
        }\n\
        main(): Unit { }\n";
    let errs = messages(&parse(src));
    assert!(
        has(&errs, "未正确实现接口方法 'compare'"),
        "struct S <: Comparable<S> 缺 compare 应被拒绝: {:?}",
        errs
    );
}

#[test]
fn w127b_comparable_enum_missing_compare_rejected() {
    let src = "enum E <: Comparable<E> {\n\
        \x20   | A\n\
        }\n\
        main(): Unit { }\n";
    let errs = messages(&parse(src));
    assert!(
        has(&errs, "未正确实现接口方法 'compare'"),
        "enum E <: Comparable<E> 缺 compare 应被拒绝: {:?}",
        errs
    );
}

#[test]
fn w127b_comparable_enum_with_compare_ok() {
    let src = "enum E <: Comparable<E> {\n\
        \x20   | A\n\
        \x20   public func compare(o: E): Ordering { Ordering.EQ }\n\
        }\n\
        main(): Unit { }\n";
    let errs = messages(&parse(src));
    assert!(
        !has(&errs, "未正确实现接口方法 'compare'"),
        "提供 compare 的 enum 不应误报: {:?}",
        errs
    );
}
