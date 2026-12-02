//! w126b 单元测试：`collect_member_accesses` 的运算符访问收集与类体上下文定型
//! （跨包可见性链修复的 sema 侧前件）。
//!
//! 多文件跨包可见性本体由 `src/pipeline.rs` 的
//! `check_cross_package_visibility` 判定（见 pipeline 单测 w126b_*），此处只验证
//! 收集器为它提供的三项信息：接收者类型、成员名（含 `op_*` 运算符名）、访问点
//! 所在类（`Option<类名>`，顶层为 `None`）。

use super::collect_member_accesses;
use std::collections::HashSet;

fn parse(source: &str) -> crate::ast::Program {
    crate::pipeline::parse_source_ast(source).expect("语法解析应成功")
}

fn known(names: &[&str]) -> HashSet<String> {
    names.iter().map(|s| s.to_string()).collect()
}

fn has_access(
    v: &[(String, String, Option<String>)],
    ty: &str,
    mem: &str,
    ctx: Option<&str>,
) -> bool {
    v.iter().any(|(t, m, c)| {
        t == ty && m == mem && c.as_deref() == ctx
    })
}

/// 结构体运算符重载：`a + a` 收集为 `(A, op_add, 所在类)`。
#[test]
fn w126b_collects_operator_access() {
    let p = parse(
        "struct A {\n\
             operator func +(_: A) {}\n\
         }\n\
         main() { A() + A() }\n",
    );
    let v = collect_member_accesses(&p, &known(&["A"]));
    assert!(
        has_access(&v, "A", "op_add", None),
        "顶层 `A() + A()` 应收集 (A, op_add, None): {:?}",
        v
    );
}

/// 一元运算符同样收集（`-a` → `op_sub`），并携带类体上下文。
///
/// 注意：struct/enum 成员方法以 `Type.method` 全名存放在 `program.functions`，
/// 收集器对它们按顶层处理（ctx = None）；只有 class 方法体记录所属类名。
#[test]
fn w126b_collects_unary_operator_in_class_body() {
    let p = parse(
        "class A {\n\
             init() {}\n\
             operator func -(): A { A() }\n\
             func f() { let a = A(); let b = -a }\n\
         }\n\
         main() {}\n",
    );
    let v = collect_member_accesses(&p, &known(&["A"]));
    assert!(
        has_access(&v, "A", "op_sub", Some("A")),
        "类体内 `-a` 应收集 (A, op_sub, Some(A)): {:?}",
        v
    );
}

/// 类方法体内通过局部对象访问成员：上下文为该类名；顶层函数内为 None。
#[test]
fn w126b_context_is_enclosing_class_only() {
    let p = parse(
        "class B {\n\
             protected var x = 1\n\
         }\n\
         class D <: B {\n\
             func g() { let o = D(); print(o.x) }\n\
         }\n\
         main() { let o = D(); print(o.x) }\n",
    );
    let v = collect_member_accesses(&p, &known(&["B", "D"]));
    assert!(
        has_access(&v, "D", "x", Some("D")),
        "D.g 内访问应带上下文 Some(D): {:?}",
        v
    );
    assert!(
        has_access(&v, "D", "x", None),
        "main 内访问应带上下文 None: {:?}",
        v
    );
}

/// 空字面量边界：无成员访问时返回空表（不 panic）。
#[test]
fn w126b_empty_program_no_accesses() {
    let p = parse("main() { println(1) }\n");
    let v = collect_member_accesses(&p, &known(&[]));
    assert!(v.is_empty(), "无成员访问应为空: {:?}", v);
}

/// 非已知类型的接收者不收集（避免误报 std/未知类型）。
#[test]
fn w126b_unknown_receiver_not_collected() {
    let p = parse("main() { let s = foo(); s.bar() }\n");
    let v = collect_member_accesses(&p, &known(&[]));
    assert!(
        !v.iter().any(|(_, m, _)| m == "bar"),
        "未知类型接收者不应收集: {:?}",
        v
    );
}
