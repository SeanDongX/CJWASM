//! w127c 单元测试：两处 sema 判定修正。
//!
//! 1. 结构体 `static let/var` 以自身构造器初始化是合法的（cjc 1.0.5 实测），
//!    只有**实例**字段默认值构造同类型才构成递归构造（2.1.10.2(41)）。
//! 2. 内建 `Ordering` 的无载荷变体（LT/EQ/GT）在表达式位置可裸名使用
//!    （`let x: Ordering = LT`、`o == GT`），与 match 模式一致。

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
fn w127c_static_field_self_ctor_allowed() {
    let src = "struct Vec2 {\n\
        \x20   let x: Int64\n\
        \x20   let y: Int64\n\
        \x20   static let origin = Vec2(0, 0)\n\
        \x20   static var last: Vec2 = Vec2(1, 1)\n\
        \x20   public init(x: Int64, y: Int64) { this.x = x; this.y = y }\n\
        }\n\
        main() { println(Vec2.origin.x); println(Vec2.last.y) }\n";
    let errs = errs_of(src);
    assert!(errs.is_empty(), "static 字段自身初始化应合法，实得 {:?}", errs);
}

#[test]
fn w127c_instance_field_self_ctor_rejected() {
    let src = "struct S {\n\
        \x20   let s: S = S()\n\
        \x20   public init() {}\n\
        }\n\
        main() { let x = S(); println(\"ok\") }\n";
    let errs = errs_of(src);
    assert!(
        errs.iter().any(|e| e.contains("无限递归")),
        "实例字段递归构造应被拒收，实得 {:?}",
        errs
    );
}

#[test]
fn w127c_ordering_bare_variant_in_expr_ok() {
    let src = "main() {\n\
        \x20   let x: Ordering = LT\n\
        \x20   println(x == GT)\n\
        \x20   println(x != EQ)\n\
        \x20   let y = Ordering.GT\n\
        \x20   println(y == GT)\n\
        }\n";
    let errs = errs_of(src);
    assert!(errs.is_empty(), "Ordering 裸变体表达式应合法，实得 {:?}", errs);
}

#[test]
fn w127c_ordering_bare_variant_in_match_ok() {
    let src = "main() {\n\
        \x20   let o = 5.compare(3)\n\
        \x20   let r = match (o) {\n\
        \x20       case LT => 1\n\
        \x20       case EQ => 2\n\
        \x20       case GT => 3\n\
        \x20   }\n\
        \x20   println(r)\n\
        }\n";
    let errs = errs_of(src);
    assert!(errs.is_empty(), "Ordering 裸变体 match 应合法，实得 {:?}", errs);
}

#[test]
fn w127c_ordering_unknown_variant_still_rejected() {
    let src = "main() {\n\
        \x20   let x: Ordering = NOPE\n\
        \x20   println(x)\n\
        }\n";
    let errs = errs_of(src);
    assert!(
        errs.iter().any(|e| e.contains("未定义的标识符") || e.contains("NOPE")),
        "未知 Ordering 变体名应被拒收，实得 {:?}",
        errs
    );
}

#[test]
fn w127c_ordering_match_nonexhaustive_rejected() {
    let src = "main() {\n\
        \x20   let o = 5.compare(3)\n\
        \x20   let r = match (o) {\n\
        \x20       case LT => 1\n\
        \x20       case EQ => 2\n\
        \x20   }\n\
        \x20   println(r)\n\
        }\n";
    let errs = errs_of(src);
    assert!(
        errs.iter().any(|e| e.contains("穷尽") || e.contains("GT")),
        "缺少 GT 分支的 Ordering match 应被拒收，实得 {:?}",
        errs
    );
}
