//! w125b 回归测试：
//! - static const 成员函数不要求类型定义 const init（16.4）；实例 const 成员函数仍要求。
//! - enum 的 where 子句可位于父接口 `<:` 之后（2.1.11.1(1)）。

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

/// static const 成员函数无实例接收者，不应要求类型定义 const init（16.4）。
#[test]
fn w125b_static_const_struct_func_no_const_init() {
    let p = parse(
        "struct S {\n\
             static const z: Int64 = 4\n\
             static const func f(): Int64 { z + 1 }\n\
         }\n\
         main() { println(S.f()) }\n",
    );
    let errs = messages(&p);
    assert!(
        !has(&errs, "要求类型 'S' 定义 const init"),
        "static const func 不应要求 const init: {:?}",
        errs
    );
}

/// 实例 const 成员函数仍须类型定义 const init（守住放宽边界）。
#[test]
fn w125b_instance_const_func_still_requires_const_init() {
    let p = parse(
        "struct S {\n\
             const func f(): Int64 { 1 }\n\
         }\n\
         main() { println(S().f()) }\n",
    );
    let errs = messages(&p);
    assert!(
        has(&errs, "要求类型 'S' 定义 const init"),
        "实例 const func 应仍要求 const init: {:?}",
        errs
    );
}

/// `enum E<T> <: I where T <: I { ... }` —— where 位于父接口之后应可解析。
#[test]
fn w125b_enum_where_after_super_parses() {
    let p = parse(
        "interface I {}\n\
         enum E<T> <: I where T <: I {\n\
             | A(T)\n\
             | B\n\
         }\n\
         main() { println(\"ok\") }\n",
    );
    let errs = messages(&p);
    assert!(
        !errs.iter().any(|m| m.contains("Where") || m.contains("where")),
        "enum 父接口后的 where 不应报语法/约束错误: {:?}",
        errs
    );
}
