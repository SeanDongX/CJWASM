//! w118c 回归测试：静态字段初始化顺序（6.1.2.2）。
//!
//! cjc 1.0.5 实测规则（见 batch-118 探针 b118c_s*）：
//! - 静态字段初始化式读取「同一文件内声明在其后（含自身）」的静态字段 → 拒收；
//! - 同类内裸标识符、`A.z` 限定形式均适用；
//! - 同类别（类→类 / 结构体→结构体）的后续类型引用 → 拒收；
//! - 引用更早声明者的静态字段 → 合法；
//! - 引用函数/顶层变量（顶层变量的先定义后使用另由 3.2.3.1(4) 处理后）不在此列。

use super::check_static_field_init_order;

fn parse(source: &str) -> crate::ast::Program {
    crate::pipeline::parse_source_ast(source).expect("语法解析应成功")
}

fn messages(program: &crate::ast::Program) -> Vec<String> {
    let mut errs = Vec::new();
    check_static_field_init_order(program, &mut errs);
    errs.into_iter().map(|e| e.message).collect()
}

fn has(errs: &[String], needle: &str) -> bool {
    errs.iter().any(|m| m.contains(needle))
}

#[test]
fn w118c_same_class_later_rejected() {
    let src = "class A {\n\
         static var x = A.z\n\
         static var z = 1\n\
         }\n\
         main() { println(A.x) }\n";
    let errs = messages(&parse(src));
    assert!(has(&errs, "尚未初始化"), "同类后声明静态字段应拒收: {:?}", errs);
}

#[test]
fn w118c_same_class_earlier_accepted() {
    let src = "class A {\n\
         static var z = 1\n\
         static var x = A.z\n\
         }\n\
         main() { println(A.x) }\n";
    let errs = messages(&parse(src));
    assert!(errs.is_empty(), "引用先声明静态字段应合法: {:?}", errs);
}

#[test]
fn w118c_same_class_bare_later_rejected() {
    let src = "class A {\n\
         static var x = z\n\
         static var z = 1\n\
         }\n\
         main() { println(A.x) }\n";
    let errs = messages(&parse(src));
    assert!(has(&errs, "尚未初始化"), "同类裸标识符后声明应拒收: {:?}", errs);
}

#[test]
fn w118c_self_reference_rejected() {
    let src = "class A {\n\
         static var x: Int64 = A.x\n\
         }\n\
         main() { println(A.x) }\n";
    let errs = messages(&parse(src));
    assert!(has(&errs, "尚未初始化"), "静态字段自引用应拒收: {:?}", errs);
}

#[test]
fn w118c_cross_class_later_rejected() {
    let src = "class A {\n\
         static var y = B.f\n\
         }\n\
         class B {\n\
         static var f = 7\n\
         }\n\
         main() { println(A.y) }\n";
    let errs = messages(&parse(src));
    assert!(has(&errs, "尚未初始化"), "引用后声明类的静态字段应拒收: {:?}", errs);
}

#[test]
fn w118c_cross_class_earlier_accepted() {
    let src = "class B {\n\
         static var f = 7\n\
         }\n\
         class A {\n\
         static var y = B.f\n\
         }\n\
         main() { println(A.y) }\n";
    let errs = messages(&parse(src));
    assert!(errs.is_empty(), "引用先声明类静态字段应合法: {:?}", errs);
}

#[test]
fn w118c_struct_later_rejected() {
    let src = "struct A {\n\
         static var y = B.f\n\
         }\n\
         struct B {\n\
         static var f = 7\n\
         }\n\
         main() { println(A.y) }\n";
    let errs = messages(&parse(src));
    assert!(has(&errs, "尚未初始化"), "引用后声明结构体静态字段应拒收: {:?}", errs);
}

#[test]
fn w118c_nested_expr_later_rejected() {
    let src = "class A {\n\
         static var x = 1 + A.z\n\
         static var z = 2\n\
         }\n\
         main() { println(A.x) }\n";
    let errs = messages(&parse(src));
    assert!(has(&errs, "尚未初始化"), "嵌套表达式中的后声明引用应拒收: {:?}", errs);
}

#[test]
fn w118c_lambda_body_later_rejected() {
    let src = "class A {\n\
         static var f = { => A.z }\n\
         static var z = 1\n\
         }\n\
         main() { println(A.f()) }\n";
    let errs = messages(&parse(src));
    assert!(has(&errs, "尚未初始化"), "lambda 体内的后声明引用应拒收: {:?}", errs);
}

#[test]
fn w118c_function_reference_accepted() {
    // 引用后声明函数不是静态变量的前向引用。
    let src = "class A {\n\
         static var x = f()\n\
         }\n\
         func f(): Int64 { 5 }\n\
         main() { println(A.x) }\n";
    let errs = messages(&parse(src));
    assert!(errs.is_empty(), "引用后声明函数应合法: {:?}", errs);
}

#[test]
fn w118c_cross_kind_later_rejected() {
    // w119c：跨类别（类↔结构体）顺序改由 parser 的统一 decl_order 判定；
    // cjc 1.0.5 实测按文本声明序拒收（batch-119 探针 b119c_n01/n02）。
    let src = "struct A {\n\
         static var y = B.f\n\
         }\n\
         class B {\n\
         static var f = 7\n\
         }\n\
         main() { println(A.y) }\n";
    let errs = messages(&parse(src));
    assert!(has(&errs, "尚未初始化"), "跨类别后声明引用应拒收: {:?}", errs);
}

// ─── 11.1.1(4)：每个文件只能有一个 package 声明 ───────────────────────────

#[test]
fn w118c_duplicate_package_rejected() {
    let src = "package a\npackage a\nmain() { }\n";
    assert!(
        crate::pipeline::parse_source_ast(src).is_err(),
        "同文件两个 package 声明应被解析器拒收（11.1.1(4)）"
    );
}

#[test]
fn w118c_single_package_accepted() {
    let src = "package demo.pkg\nmain() { }\n";
    assert!(
        crate::pipeline::parse_source_ast(src).is_ok(),
        "单个 package 声明应合法"
    );
}
