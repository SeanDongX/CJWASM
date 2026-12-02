//! w126a 回归测试：源码级拒收与 Rune unicode 扩展方法。
//!
//! 1. `tuple.N` 显式点号下标（cjc 1.0.5 解析期拒收，元组下标语法为 `t[0]`）；
//!    解析器为元组解构生成的下标不得被误拒。
//! 2. 泛型形参构造调用 `T()` / `T(..)`（cjc: '()' is not a static member of
//!    exposed generic parameter 'T'）；值形参同名遮蔽时放行。
//! 3. Rune unicode 扩展方法的静态返回类型（谓词 Bool / 大小写转换 Rune）。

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

#[test]
fn w126a_tuple_dot_index_rejected() {
    let errs = messages(&parse(
        "main() {\n let t = (1, 2)\n println(t.0)\n}\n",
    ));
    assert!(has(&errs, "found literal '.0'"), "{:?}", errs);
    let errs = messages(&parse(
        "main() {\n let t = (1, 2)\n let x = t.1\n println(x)\n}\n",
    ));
    assert!(has(&errs, "found literal '.1'"), "{:?}", errs);
}

#[test]
fn w126a_tuple_destructure_not_rejected() {
    // let 元组解构 / for 元组解构由解析器展开为下标，合法。
    let errs = messages(&parse(
        "main() {\n let (a, b) = (1, 2)\n println(a)\n println(b)\n}\n",
    ));
    assert!(errs.is_empty(), "{:?}", errs);
    let errs = messages(&parse(
        "main() {\n for ((x, y) in [(1, 2), (3, 4)]) { println(x + y) }\n}\n",
    ));
    assert!(errs.is_empty(), "{:?}", errs);
}

#[test]
fn w126a_generic_param_ctor_rejected() {
    let errs = messages(&parse(
        "func f<T>() {\n let x = T()\n}\nmain() { f<Int64>() }\n",
    ));
    assert!(has(&errs, "exposed generic parameter 'T'"), "{:?}", errs);
    let errs = messages(&parse(
        "func f<T>(v: Int64) {\n let x = T(v)\n}\nmain() { f<Int64>(3) }\n",
    ));
    assert!(has(&errs, "exposed generic parameter 'T'"), "{:?}", errs);
    let errs = messages(&parse(
        "class Box<T> {\n func make(): Unit {\n  let x = T()\n }\n}\nmain() { }\n",
    ));
    assert!(has(&errs, "exposed generic parameter 'T'"), "{:?}", errs);
}

#[test]
fn w126a_generic_param_shadowed_by_value_param_ok() {
    // 值形参 t 遮蔽类型形参 t：`t()` 是函数值调用，cjc 接受。
    let errs = messages(&parse(
        "func f<t>(t: () -> Unit) {\n t()\n}\nmain() { f<Int64>({ => () }) }\n",
    ));
    assert!(errs.is_empty(), "{:?}", errs);
}

#[test]
fn w126a_rune_unicode_method_return_types() {
    let ctx = crate::chir::type_inference::TypeInferenceContext::new();
    let rune = crate::ast::Type::Rune;
    for m in [
        "isAscii",
        "isAsciiLetter",
        "isAsciiLowerCase",
        "isAsciiUpperCase",
        "isAsciiNumber",
        "isAsciiWhiteSpace",
        "isLetter",
        "isLowerCase",
        "isUpperCase",
        "isNumber",
        "isWhiteSpace",
    ] {
        let t = ctx.infer_method_return(&rune, m, &[]).expect("推断应成功");
        assert_eq!(t, crate::ast::Type::Bool, "{} 应返回 Bool", m);
    }
    for m in ["toUpperCase", "toLowerCase"] {
        let t = ctx.infer_method_return(&rune, m, &[]).expect("推断应成功");
        assert_eq!(t, crate::ast::Type::Rune, "{} 应返回 Rune", m);
    }
}
