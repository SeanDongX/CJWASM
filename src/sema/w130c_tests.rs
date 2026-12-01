//! w130c 单元测试：`Option<E>`（E 为用户枚举）嵌套模式穷尽性。
//!
//! 旧实现 `check_enum_match_exhaustive` 仅对 `Option<Option<T>>` 载荷递归判定，
//! 用户枚举载荷的 `Some(A) | Some(B)` 被误报「缺少 Some」。修复后：`None` 臂 +
//! 覆盖 E 全部变体的 `Some(变体)` 臂即判穷尽（含 `Option<Option<E>>` 深嵌套）。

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

/// `Some(Red)/Some(Green)/None` 覆盖 `Option<Color>` 全部变体 → 接受。
#[test]
fn w130c_option_nullary_enum_exhaustive() {
    let src = "enum Color { | Red | Green }\n\
        func f(o: Option<Color>): Int64 {\n\
        \x20   match (o) {\n\
        \x20       case Some(Red) => 1\n\
        \x20       case Some(Green) => 2\n\
        \x20       case None => 0\n\
        \x20   }\n\
        }\n\
        main() { println(f(Some(Red))) }\n";
    let errs = errs_of(src);
    assert!(errs.is_empty(), "Some(各变体)+None 应穷尽，实得 {:?}", errs);
}

/// 缺少 `Blue` 变体臂 → 仍须判未穷尽。
#[test]
fn w130c_option_nullary_enum_missing_variant_rejected() {
    let src = "enum Color { | Red | Green | Blue }\n\
        func f(o: Option<Color>): Int64 {\n\
        \x20   match (o) {\n\
        \x20       case Some(Red) => 1\n\
        \x20       case Some(Green) => 2\n\
        \x20       case None => 0\n\
        \x20   }\n\
        }\n\
        main() { println(f(Some(Red))) }\n";
    let errs = errs_of(src);
    assert!(
        errs.iter().any(|e| e.contains("未穷尽") || e.contains("exhaustive")),
        "缺 Blue 应判未穷尽，实得 {:?}",
        errs
    );
}

/// `Option<Option<Dir>>` 深嵌套：`Some(Some(Up))/Some(Some(Down))/Some(None)/None`
/// 完整覆盖 → 接受。
#[test]
fn w130c_option_option_enum_exhaustive() {
    let src = "enum Dir { | Up | Down }\n\
        func g(oo: Option<Option<Dir>>): Int64 {\n\
        \x20   match (oo) {\n\
        \x20       case Some(Some(Up)) => 11\n\
        \x20       case Some(Some(Down)) => 22\n\
        \x20       case Some(None) => 33\n\
        \x20       case None => 44\n\
        \x20   }\n\
        }\n\
        main() { println(g(None)) }\n";
    let errs = errs_of(src);
    assert!(errs.is_empty(), "深嵌套穷尽应接受，实得 {:?}", errs);
}
