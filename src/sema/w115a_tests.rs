//! w115a 回归测试：batch-114 递延项
//!
//! - n07：泛型容器类型实参不变性（`ArrayList<Getter<String>>` 不能赋给
//!   `ArrayList<Getter<Int64>>`，cjc 报 mismatched types）；
//! - n08：struct/enum 静态泛型调用实参类型核验（`S.id<Int64>("hi")` 应拒收）。
//!
//! 每项同时给出相邻合法形态，确保收紧只拒绝负例而误伤正例。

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

const N07_PRELUDE: &str = "import std.collection.*\n\
    interface Getter<T> {\n\
    \x20   func get(): T\n\
    }\n\
    class GBox<T> <: Getter<T> {\n\
    \x20   GBox(let v: T) {}\n\
    \x20   public func get(): T { return v }\n\
    }\n";

// ─── n07：泛型容器类型实参不变性 ─────────────────────────────────────────

#[test]
fn w115a_n07_container_type_args_invariant_rejected() {
    let src = format!(
        "{}func sumAll(list: ArrayList<Getter<Int64>>): Int64 {{ 0 }}\n\
         main() {{ let ls = ArrayList<Getter<String>>()\n sumAll(ls) }}\n",
        N07_PRELUDE
    );
    let errs = messages(&parse(&src));
    assert!(
        has(&errs, "泛型实参不一致"),
        "ArrayList<Getter<String>> 赋给 ArrayList<Getter<Int64>> 应被拒绝: {:?}",
        errs
    );
}

#[test]
fn w115a_n07_container_exact_type_args_accepted() {
    let src = format!(
        "{}func sumAll(list: ArrayList<Getter<Int64>>): Int64 {{ 0 }}\n\
         main() {{ let ls = ArrayList<Getter<Int64>>()\n sumAll(ls) }}\n",
        N07_PRELUDE
    );
    let errs = messages(&parse(&src));
    assert!(
        !has(&errs, "泛型实参不一致"),
        "类型实参一致的 ArrayList 不应误报: {:?}",
        errs
    );
}

#[test]
fn w115a_n07_parent_child_container_rejected() {
    // cjc：ArrayList 不变型，ArrayList<B> 不能赋给 ArrayList<A>（即使 B <: A）。
    let src = "import std.collection.*\n\
        open class A { }\n\
        class B <: A { }\n\
        func take(x: ArrayList<A>) { }\n\
        main() { let lb = ArrayList<B>()\n take(lb) }\n";
    let errs = messages(&parse(src));
    assert!(
        has(&errs, "泛型实参不一致"),
        "ArrayList<B> 赋给 ArrayList<A> 应被拒绝: {:?}",
        errs
    );
}

// ─── n08：静态泛型调用实参类型核验 ───────────────────────────────────────

#[test]
fn w115a_n08_static_generic_arg_mismatch_rejected() {
    let src = "struct S {\n\
        \x20   static func id<T>(x: T): T { return x }\n\
        }\n\
        main() { S.id<Int64>(\"hi\") }\n";
    let errs = messages(&parse(src));
    assert!(
        has(&errs, "静态泛型函数 'S.id'"),
        "S.id<Int64>(\"hi\") 应被拒绝: {:?}",
        errs
    );
}

#[test]
fn w115a_n08_static_generic_arg_ok() {
    for src in [
        "struct S {\n\
         \x20   static func id<T>(x: T): T { return x }\n\
         }\n\
         main() { S.id<Int64>(42) }\n",
        "struct S {\n\
         \x20   static func id<T>(x: T): T { return x }\n\
         }\n\
         main() { let v: Int64 = 7\n S.id<Int64>(v) }\n",
        "struct S {\n\
         \x20   static func id<T>(x: T): T { return x }\n\
         }\n\
         main() { S.id<String>(\"hi\") }\n",
    ] {
        let errs = messages(&parse(src));
        assert!(
            !has(&errs, "静态泛型函数"),
            "合法静态泛型调用不应误报: {} => {:?}",
            src,
            errs
        );
    }
}

#[test]
fn w115a_n08_prefixed_static_generic_arg_mismatch_rejected() {
    // `E<Int64>.of<Int64>("hi")`：类级 T:=Int64、方法级 U:=Int64，x:U 应为 Int64。
    let bad = "enum E<T> {\n\
        \x20   | A(T)\n\
        \x20   | B\n\
        \x20   static func of<U>(x: U): E<U> { return E<U>.A(x) }\n\
        }\n\
        main() { E<Int64>.of<Int64>(\"hi\") }\n";
    let errs = messages(&parse(bad));
    assert!(
        has(&errs, "静态泛型函数 'E.of'"),
        "E<Int64>.of<Int64>(\"hi\") 应被拒绝: {:?}",
        errs
    );

    let ok = "enum E<T> {\n\
        \x20   | A(T)\n\
        \x20   | B\n\
        \x20   static func of<U>(x: U): E<U> { return E<U>.A(x) }\n\
        }\n\
        main() { E<Int64>.of<String>(\"hi\") }\n";
    let errs = messages(&parse(ok));
    assert!(
        !has(&errs, "静态泛型函数"),
        "E<Int64>.of<String>(\"hi\") 不应误报: {:?}",
        errs
    );
}
