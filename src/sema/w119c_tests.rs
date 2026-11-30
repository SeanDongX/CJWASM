//! w119c 回归测试：
//!
//! 1. 跨类别（类↔结构体）静态字段初始化序（6.1.2.2）——由 parser 的统一
//!    顶层声明序 `decl_order` 判定，引用本文文件中**后声明**类型（任意类别）
//!    的静态字段 → 拒收；引用先声明者 → 合法。cjc 1.0.5 实测一致
//!    （batch-119 探针 b119c_s*）。
//! 2. 禁止导入当前包自身（11.1.3(15)，cjc: "package 'P' should not import
//!    itself"）——`package P` 文件导入包路径恰为 P 的 import 语句拒收。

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

// ─── 跨类别静态字段初始化序 ─────────────────────────────────────────────

#[test]
fn w119c_class_before_struct_rejected() {
    // 类 A 先声明、静态初始化读取后声明的结构体 B 的静态字段 → 拒收。
    let src = "class A {\n\
         static var x: Int64 = B.z\n\
         }\n\
         struct B {\n\
         static var z: Int64 = 42\n\
         }\n\
         main() { println(A.x) }\n";
    let errs = messages(&parse(src));
    assert!(has(&errs, "尚未初始化"), "类引用后声明结构体静态字段应拒收: {:?}", errs);
}

#[test]
fn w119c_struct_before_class_rejected() {
    // 结构体 B 先声明、静态初始化读取后声明的类 A 的静态字段 → 拒收。
    let src = "struct B {\n\
         static var z: Int64 = A.x\n\
         }\n\
         class A {\n\
         static var x: Int64 = 42\n\
         }\n\
         main() { println(B.z) }\n";
    let errs = messages(&parse(src));
    assert!(has(&errs, "尚未初始化"), "结构体引用后声明类静态字段应拒收: {:?}", errs);
}

#[test]
fn w119c_struct_before_class_accepted() {
    let src = "struct B {\n\
         static var z: Int64 = 42\n\
         }\n\
         class A {\n\
         static var x: Int64 = B.z\n\
         }\n\
         main() { println(A.x) }\n";
    let errs = messages(&parse(src));
    assert!(errs.is_empty(), "引用先声明结构体静态字段应合法: {:?}", errs);
}

#[test]
fn w119c_class_before_struct_accepted() {
    let src = "class A {\n\
         static var x: Int64 = 42\n\
         }\n\
         struct B {\n\
         static var z: Int64 = A.x\n\
         }\n\
         main() { println(B.z) }\n";
    let errs = messages(&parse(src));
    assert!(errs.is_empty(), "引用先声明类静态字段应合法: {:?}", errs);
}

#[test]
fn w119c_decl_order_recorded_in_text_order() {
    // 类/结构体的 decl_order 按源文件文本序统一编号（函数等其它顶层声明也占位）。
    let p = parse("class A {}\nstruct B {}\nfunc f() {}\nclass C {}\n");
    assert_eq!(p.classes[0].name, "A");
    assert_eq!(p.classes[0].decl_order, 0);
    assert_eq!(p.structs[0].name, "B");
    assert_eq!(p.structs[0].decl_order, 1);
    assert_eq!(p.classes[1].name, "C");
    assert_eq!(p.classes[1].decl_order, 3);
}

#[test]
fn w119c_cross_file_reference_not_judged() {
    // 被引用类型不在本文件 → 不受本文件声明顺序限制（3.2.3.1(3)）。逐文件检查时
    // 该 Program 中不存在 B，故不应报错。
    let src = "class A {\n\
         static var y = B.f\n\
         }\n\
         main() { println(A.y) }\n";
    let errs = messages(&parse(src));
    assert!(errs.is_empty(), "跨文件引用不应按本文件顺序误判: {:?}", errs);
}

// ─── 11.1.3(15)：禁止导入当前包自身 ─────────────────────────────────────

#[test]
fn w119c_self_import_qualified_rejected() {
    assert!(
        crate::pipeline::parse_source_ast("package p1\nimport p1.currentYear\nmain() { }\n").is_err(),
        "package p1 导入 p1.currentYear 应拒收（导入自身）"
    );
}

#[test]
fn w119c_self_import_wildcard_rejected() {
    assert!(
        crate::pipeline::parse_source_ast("package p1\nimport p1.*\nmain() { }\n").is_err(),
        "package p1 导入 p1.* 应拒收（导入自身）"
    );
}

#[test]
fn w119c_self_import_alias_rejected() {
    assert!(
        crate::pipeline::parse_source_ast("package p1\nimport p1.foo as bar\nfunc foo() { }\nmain() { }\n")
            .is_err(),
        "package p1 通过别名导入 p1.foo 应拒收（导入自身）"
    );
}

#[test]
fn w119c_self_import_nested_package_rejected() {
    assert!(
        crate::pipeline::parse_source_ast("package a.b\nimport a.b.*\nmain() { }\n").is_err(),
        "package a.b 导入 a.b.* 应拒收（导入自身）"
    );
}

#[test]
fn w119c_import_parent_package_not_self_accepted() {
    // `package a.b; import a.b` 按 cjc 解释为「从包 a 导入声明 b」，不是自身导入。
    assert!(
        crate::pipeline::parse_source_ast("package a.b\nimport a.b\nfunc b() { }\nmain() { }\n").is_ok(),
        "导入父包中的同名声明不应判为自身导入"
    );
}

#[test]
fn w119c_import_sibling_package_accepted() {
    assert!(
        crate::pipeline::parse_source_ast("package p2\nimport p1.foo\nmain() { }\n").is_ok(),
        "导入其它包应合法"
    );
}

#[test]
fn w119c_import_local_shadow_accepted() {
    // cjc 实测：导入项与本地顶层声明同名仅告警（imported decl is shadowed），不拒收。
    assert!(
        crate::pipeline::parse_source_ast(
            "import std.collection.ArrayList\nclass ArrayList { }\nmain() { }\n"
        )
        .is_ok(),
        "导入名与本地声明同名（遮蔽）应合法"
    );
}

#[test]
fn w119c_separate_file_self_import_accepted() {
    // SEPARATE-FILE 规格把多包片段并入一个源文件，package_name 只反映首段；
    // 后续片段的 `import other.*` 不应误判为自身导入。
    let src = "// SEPARATE-FILE: other.cj\npackage other\nfunc f() { }\n\
               // SEPARATE-FILE: otherOther.cj\npackage otherOther\nimport other.*\nmain() { }\n";
    assert!(
        crate::pipeline::parse_source_ast(src).is_ok(),
        "SEPARATE-FILE 片段内的跨片段导入不应误判为自身导入"
    );
}
