//! w128b 回归测试：
//!
//! 1. class/interface 继承链成环拒收（cjc: `inheritance cycle detected:
//!    'A->B->A'`），同文件与跨文件均覆盖；
//! 2. `Comparable<T>` 的 `compare` 声明返回类型须为 `Ordering`
//!    （cjc: `return type of 'compare' is not identical or not a subtype of the
//!    overridden/redefined/implement function`）；
//! 3. 相邻合法形态不误伤（无环继承链、Ordering/别名返回、无 Comparable 的
//!    compare 返回 Int64）。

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

// ─── 继承环 ─────────────────────────────────────────────────────────────

#[test]
fn w128b_interface_cycle_single_file_rejected() {
    let src = "interface A <: B { func a(): Int64 }\n\
        interface B <: A { func b(): Int64 }\n\
        main(): Unit { }\n";
    let errs = messages(&parse(src));
    assert!(
        has(&errs, "继承循环"),
        "interface A <: B / B <: A 应被拒绝: {:?}",
        errs
    );
}

#[test]
fn w128b_class_extends_cycle_rejected() {
    let src = "open class A <: B { }\n\
        open class B <: A { }\n\
        main(): Unit { }\n";
    let errs = messages(&parse(src));
    assert!(has(&errs, "继承循环"), "class 继承环应被拒绝: {:?}", errs);
}

#[test]
fn w128b_interface_cycle_cross_file_rejected() {
    // 两个源文件各自声明一半的环（官方 a02_04 形态）。
    let f1 = parse("package p\ninterface Inter1 <: Inter2 { func getInt(): Int64 }\n");
    let f2 = parse("package p\ninterface Inter2 <: Inter1 { func getInt2(): Int64 }\n");
    let merged = crate::pipeline::merge_programs(vec![f1, f2]);
    let errs = messages(&merged);
    assert!(
        has(&errs, "继承循环"),
        "跨文件接口继承环应被拒绝: {:?}",
        errs
    );
}

#[test]
fn w128b_acyclic_inheritance_ok() {
    let src = "interface A { func a(): Int64 }\n\
        interface B <: A { func b(): Int64 }\n\
        interface C <: B { func c(): Int64 }\n\
        class D <: C { public func a(): Int64 { 1 }\n public func b(): Int64 { 2 }\n public func c(): Int64 { 3 } }\n\
        main(): Unit { }\n";
    let errs = messages(&parse(src));
    assert!(!has(&errs, "继承循环"), "无环继承链不应误报: {:?}", errs);
}

// ─── Comparable.compare 返回类型 ─────────────────────────────────────────

#[test]
fn w128b_comparable_bad_return_rejected() {
    let src = "class Foo <: Comparable<Foo> {\n\
        \x20   public func compare(o: Foo): Int64 { 0 }\n\
        }\n\
        main(): Unit { }\n";
    let errs = messages(&parse(src));
    assert!(
        has(&errs, "返回类型必须是 Ordering"),
        "compare 返回 Int64 应被拒绝: {:?}",
        errs
    );
}

#[test]
fn w128b_comparable_bad_return_struct_rejected() {
    let src = "struct S <: Comparable<S> {\n\
        \x20   S(let v: Int64) {}\n\
        \x20   public func compare(o: S): Int64 { 0 }\n\
        }\n\
        main(): Unit { }\n";
    let errs = messages(&parse(src));
    assert!(
        has(&errs, "返回类型必须是 Ordering"),
        "struct compare 返回 Int64 应被拒绝: {:?}",
        errs
    );
}

#[test]
fn w128b_comparable_ordering_ok() {
    let src = "class Foo <: Comparable<Foo> {\n\
        \x20   public func compare(o: Foo): Ordering { Ordering.EQ }\n\
        }\n\
        main(): Unit { }\n";
    let errs = messages(&parse(src));
    assert!(
        !has(&errs, "返回类型必须是 Ordering"),
        "compare 返回 Ordering 不应误报: {:?}",
        errs
    );
}

#[test]
fn w128b_comparable_ordering_alias_ok() {
    let src = "type Ord = Ordering\n\
        class Foo <: Comparable<Foo> {\n\
        \x20   public func compare(o: Foo): Ord { Ordering.EQ }\n\
        }\n\
        main(): Unit { }\n";
    let errs = messages(&parse(src));
    assert!(
        !has(&errs, "返回类型必须是 Ordering"),
        "Ordering 类型别名返回不应误报: {:?}",
        errs
    );
}

#[test]
fn w128b_compare_without_comparable_ok() {
    let src = "class Foo {\n\
        \x20   public func compare(o: Foo): Int64 { 0 }\n\
        }\n\
        main(): Unit { }\n";
    let errs = messages(&parse(src));
    assert!(
        !has(&errs, "返回类型必须是 Ordering"),
        "未声明 Comparable 的 compare 不参与返回类型核验: {:?}",
        errs
    );
}
