//! w118a 回归测试：w117a `==` 语义边界 followups。
//!
//! cjc 1.0.5 实测：
//! - 裸 `None` 作 `==`/`!=` 左操作数报 `generic type should be used with type argument`；
//! - `Option<Float64> == 1` / `Option<Int64> == 1.0` 报 `invalid binary operator`；
//!   同一数值类别（`Option<Int64> == 1`、`Option<UInt8> == 200`、
//!   `Option<Float64> == 1.5`）合法；
//! - `println(o ?? 0 == 3)`（`??` 右操作数类型与载荷不一致）在打印族泛型实参上下文
//!   合法，而有期望类型的声明/赋值上下文仍报 mismatched types；
//! - `Result` 变量声明处报 `undeclared type name 'Result'`（用户自定义同名 enum 合法）。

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

// ─── followup 1：裸 None 左操作数 ─────────────────────────────────────────

#[test]
fn w118a_none_left_eq_rejected() {
    for src in [
        "main() {\n    let o: Option<Int64> = Some(3)\n    println(None == o)\n}\n",
        "main() {\n    println(None == None)\n}\n",
        "main() {\n    println(None == 3)\n}\n",
        "main() {\n    let o: Option<Int64> = Some(3)\n    println(None != o)\n}\n",
    ] {
        let errs = messages(&parse(src));
        assert!(
            has(&errs, "generic type should be used with type argument"),
            "裸 None 左操作数应拒收: {:?} 来源: {}",
            errs,
            src
        );
    }
}

#[test]
fn w118a_none_right_accepted() {
    let src = "main() {\n\
         let o: Option<Int64> = Some(3)\n\
         println(o == None)\n\
         println(o != None)\n\
         }\n";
    let errs = messages(&parse(src));
    assert!(errs.is_empty(), "None 作右操作数应合法: {:?}", errs);
}

// ─── followup 2：Option<数值> == 字面量类别 ───────────────────────────────

#[test]
fn w118a_option_literal_category_match_accepted() {
    let src = "main() {\n\
         let a: Option<Int64> = Some(1)\n\
         let u: Option<UInt8> = Some(200)\n\
         let f: Option<Float64> = Some(1.5)\n\
         let g: Option<Float32> = Some(2.5)\n\
         println(a == 1)\n\
         println(u == 200)\n\
         println(f == 1.5)\n\
         println(g == 2.5)\n\
         println(a != 2)\n\
         }\n";
    let errs = messages(&parse(src));
    assert!(errs.is_empty(), "同类数值字面量应合法: {:?}", errs);
}

#[test]
fn w118a_option_literal_category_mismatch_rejected() {
    for src in [
        "main() {\n    let f: Option<Float64> = Some(1.5)\n    println(f == 1)\n}\n",
        "main() {\n    let o: Option<Int64> = Some(3)\n    println(o == 1.0)\n}\n",
        "main() {\n    let o: Option<Int64> = Some(3)\n    println(o != 1.0)\n}\n",
    ] {
        let errs = messages(&parse(src));
        assert!(
            has(&errs, "invalid binary operator"),
            "字面量类别不符应拒收: {:?} 来源: {}",
            errs,
            src
        );
    }
}

// ─── followup 3：println(a ?? b) 泛型实参上下文放宽 ───────────────────────

#[test]
fn w118a_coalesce_mismatch_in_print_accepted() {
    let src = "main() {\n\
         let o: Option<Int64> = Some(3)\n\
         let n: Option<Int64> = None\n\
         println(o ?? 0 == 3)\n\
         println(n ?? 0 == 3)\n\
         println(o ?? true)\n\
         println(o ?? \"hi\")\n\
         }\n";
    let errs = messages(&parse(src));
    assert!(errs.is_empty(), "打印族实参 ?? 类型放宽应合法: {:?}", errs);
}

#[test]
fn w118a_coalesce_mismatch_outside_print_rejected() {
    let src = "main() {\n\
         let o: Option<Int64> = Some(3)\n\
         let x = o ?? 0 == 3\n\
         println(x)\n\
         }\n";
    let errs = messages(&parse(src));
    assert!(
        has(&errs, "空值合并运算符 '??' 的右侧类型不匹配"),
        "有期望类型的声明上下文仍应拒收: {:?}",
        errs
    );
}

// ─── followup 4：Result 变量声明拒收 ─────────────────────────────────────

#[test]
fn w118a_result_local_decl_rejected() {
    let src = "main() {\n\
         let r: Result<Int64, String> = Ok(5)\n\
         println(r)\n\
         }\n";
    let errs = messages(&parse(src));
    assert!(
        has(&errs, "undeclared type name 'Result'"),
        "Result 变量声明应拒收: {:?}",
        errs
    );
}

#[test]
fn w118a_user_defined_result_accepted() {
    let src = "enum Result<T, E> {\n\
         | Ok(T)\n\
         | Err(E)\n\
         }\n\
         main() {\n\
         let r: Result<Int64, String> = Ok(7)\n\
         match (r) {\n\
         case Ok(v) => println(v)\n\
         case Err(e) => println(e)\n\
         }\n\
         }\n";
    let errs = messages(&parse(src));
    assert!(
        !has(&errs, "undeclared type name 'Result'"),
        "用户自定义 Result 不应被当作未声明: {:?}",
        errs
    );
}
