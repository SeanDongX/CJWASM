//! w117a 回归测试：Option 与裸值的 `==`/`!=` 语义，以及 `println(Result)` 拒收。
//!
//! cjc 1.0.5 实测：
//! - `Option<U> == T`（裸值在右）合法：裸值被隐式包裹成 `Some(T)` 后按值比较；
//! - `T == Option<U>`（裸值在左）拒收（裸类型没有接受 Option 的 op_eq）；
//! - `Option<U> == Option<V>` 要求 V 能逐层 Some 包裹成 U；
//! - `println(Ok(..))` / `println(Err(..))` 拒收（cjc 无内建 Result/Ok/Err），
//!   而 `println(Option/Array/String/数值/Bool/Rune)` 合法。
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

// ─── Option == 裸值（合法，隐式包裹） ─────────────────────────────────────

#[test]
fn w117a_option_eq_bare_rhs_accepted() {
    let src = "main() {\n\
         let o: Option<Int64> = Some(3)\n\
         let n: Option<Int64> = None\n\
         let s: Option<String> = Some(\"hi\")\n\
         let b: Option<Bool> = Some(true)\n\
         println(o == 3)\n\
         println(o != 3)\n\
         println(n == 3)\n\
         println(s == \"hi\")\n\
         println(b == true)\n\
         println(o == Some(3))\n\
         println(n == None)\n\
         }\n";
    let errs = messages(&parse(src));
    assert!(errs.is_empty(), "合法 Option==裸值不应报错: {:?}", errs);
}

#[test]
fn w117a_option_nested_wrap_accepted() {
    let src = "main() {\n\
         let oo: Option<Option<Int64>> = Some(Some(3))\n\
         println(oo == 3)\n\
         println(oo == Some(3))\n\
         println(oo == Some(Some(3)))\n\
         }\n";
    let errs = messages(&parse(src));
    assert!(errs.is_empty(), "嵌套 Option 隐式包裹应合法: {:?}", errs);
}

#[test]
fn w117a_as_cast_option_eq_accepted() {
    // 4.28 a26 正例：`as T` 在 cjc 中结果为 Option<T>。
    let src = "main() {\n\
         let s = Option<String>.Some(\"hi\")\n\
         println(\"hi\" as String == s)\n\
         println(s == \"hi\" as String)\n\
         }\n";
    let errs = messages(&parse(src));
    assert!(errs.is_empty(), "as 表达式与 Option 比较应合法: {:?}", errs);
}

// ─── 裸值 == Option（cjc 拒收） ───────────────────────────────────────────

#[test]
fn w117a_bare_eq_option_rejected() {
    let src = "main() {\n\
         let o: Option<Int64> = Some(3)\n\
         let x: Int64 = 3\n\
         println(x == o)\n\
         }\n";
    let errs = messages(&parse(src));
    assert!(
        has(&errs, "裸类型未定义接受 Option 的 op_eq"),
        "裸变量 == Option 应被拒收: {:?}",
        errs
    );
}

#[test]
fn w117a_bare_literal_eq_some_rejected() {
    let src = "main() {\n println(3 == Some(3)) }\n";
    let errs = messages(&parse(src));
    assert!(
        has(&errs, "裸类型未定义接受 Option 的 op_eq"),
        "裸字面量 == Some(..) 应被拒收: {:?}",
        errs
    );
}

#[test]
fn w117a_option_depth_mismatch_rejected() {
    let src = "main() {\n\
         let o: Option<Int64> = Some(3)\n\
         let oo: Option<Option<Int64>> = Some(Some(3))\n\
         println(o == oo)\n\
         }\n";
    let errs = messages(&parse(src));
    assert!(
        has(&errs, "无法隐式包裹到左侧类型"),
        "Option 深度不匹配应被拒收: {:?}",
        errs
    );
}

#[test]
fn w117a_option_payload_mismatch_rejected() {
    let src = "main() {\n\
         let o: Option<Int64> = Some(3)\n\
         println(o == Some(\"x\"))\n\
         }\n";
    let errs = messages(&parse(src));
    assert!(
        has(&errs, "无法隐式包裹到左侧类型"),
        "Option 载荷类型不匹配应被拒收: {:?}",
        errs
    );
}

// ─── println(Result) 拒收；println(Option/... ) 合法 ──────────────────────

#[test]
fn w117a_print_result_rejected() {
    for (src, needle) in [
        ("main() {\n println(Ok(5)) }\n", "undeclared identifier 'Ok'"),
        ("main() {\n println(Err(\"boom\")) }\n", "undeclared identifier 'Err'"),
        ("main() {\n print(Ok(1)) }\n", "undeclared identifier 'Ok'"),
    ] {
        let errs = messages(&parse(src));
        assert!(has(&errs, needle), "{} 应被拒收: {:?}", src, errs);
    }
}

#[test]
fn w117a_print_option_and_scalars_accepted() {
    let src = "main() {\n\
         let o: Option<Int64> = Some(6)\n\
         let a = [1, 2, 3]\n\
         println(o)\n\
         println(a)\n\
         println(\"str\")\n\
         println(42)\n\
         println(true)\n\
         println(1.5)\n\
         println(r'Z')\n\
         }\n";
    let errs = messages(&parse(src));
    assert!(
        !has(&errs, "undeclared identifier"),
        "println(Option/Array/标量) 不应被误拒: {:?}",
        errs
    );
}
