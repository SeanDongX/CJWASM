//! w128c 单元测试：显式 `super(...)` 字面量实参类别与父类构造函数形参的相容性。
//!
//! cjc 1.0.5 实测：父类形参为 Int64（含经 `class D <: B<Int64>` 泛型替换得到）
//! 时，`super("x")` 编译拒收；此前 cjwasm 过接受。无法分类的表达式/类型保守
//! 放行，避免误报。

use super::validate_program;

fn parse(source: &str) -> crate::ast::Program {
    let lexer = crate::lexer::Lexer::new(source);
    let tokens: Result<Vec<_>, _> = lexer.collect();
    let tokens = tokens.expect("词法分析应成功");
    crate::parser::Parser::new(tokens)
        .with_source(source)
        .parse_program()
        .expect("语法分析应成功")
}

fn errs_of(source: &str) -> Vec<String> {
    match validate_program(&parse(source)) {
        Ok(()) => Vec::new(),
        Err(errs) => errs.into_iter().map(|e| e.message).collect(),
    }
}

#[test]
fn w128c_generic_super_arg_mismatch_rejected() {
    let src = "open class B<T> {\n\
        \x20   init(v: T) {}\n\
        }\n\
        class D <: B<Int64> {\n\
        \x20   init() { super(\"x\") }\n\
        }\n\
        main() { let d = D() }\n";
    let errs = errs_of(src);
    assert!(
        errs.iter().any(|e| e.contains("不兼容")),
        "super(\"x\") 对 B<Int64> 应被拒收，实得 {:?}",
        errs
    );
}

#[test]
fn w128c_generic_super_arg_match_ok() {
    let src = "open class B<T> {\n\
        \x20   init(v: T) {}\n\
        }\n\
        class D <: B<Int64> {\n\
        \x20   init() { super(1) }\n\
        }\n\
        main() { let d = D() }\n";
    let errs = errs_of(src);
    assert!(errs.is_empty(), "super(1) 对 B<Int64> 应合法，实得 {:?}", errs);
}

#[test]
fn w128c_non_generic_super_arg_mismatch_rejected() {
    let src = "open class P {\n\
        \x20   init(x: Int64) {}\n\
        }\n\
        class C <: P {\n\
        \x20   init() { super(\"s\") }\n\
        }\n\
        main() { let c = C() }\n";
    let errs = errs_of(src);
    assert!(
        errs.iter().any(|e| e.contains("不兼容")),
        "super(\"s\") 对 P.init(Int64) 应被拒收，实得 {:?}",
        errs
    );
}

#[test]
fn w128c_non_generic_super_arg_match_ok() {
    let src = "open class P {\n\
        \x20   init(x: String) {}\n\
        }\n\
        class C <: P {\n\
        \x20   init() { super(\"s\") }\n\
        }\n\
        main() { let c = C() }\n";
    let errs = errs_of(src);
    assert!(errs.is_empty(), "super(\"s\") 对 P.init(String) 应合法，实得 {:?}", errs);
}
