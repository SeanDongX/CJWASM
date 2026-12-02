//! w123a 回归测试：溢出策略声明级粒度 / 元组关系运算与 Hashable 键。

use super::validate_program;
use crate::ast::OverflowAttr;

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

/// w123a：解析阶段按函数名记录声明级溢出策略。
#[test]
fn w123a_overflow_attr_per_function() {
    let p = parse(
        "@OverflowSaturating\nfunc sat(): Int64 { return 1 }\n\
         @OverflowWrapping\nfunc wrap(): Int64 { return 2 }\n\
         func plain(): Int64 { return 3 }\n\
         main() { println(sat() + wrap() + plain()) }\n",
    );
    assert_eq!(
        p.attr_meta.overflow_funcs.get("sat"),
        Some(&OverflowAttr::Saturating),
        "sat 应记录 Saturating"
    );
    assert_eq!(
        p.attr_meta.overflow_funcs.get("wrap"),
        Some(&OverflowAttr::Wrapping),
        "wrap 应记录 Wrapping"
    );
    assert!(
        !p.attr_meta.overflow_funcs.contains_key("plain"),
        "未标注函数不应登记溢出策略"
    );
}

/// w123a：文件内存在标注函数时，未标注函数中的常量溢出仍须编译期拒收。
#[test]
fn w123a_unannotated_const_overflow_still_rejected() {
    let bad = parse(
        "@OverflowSaturating\nfunc sat(): Int64 { let a: Int64 = Int64.Min\n return a / -1 }\n\
         func plain(): Int64 { return 9223372036854775807 + 1 }\n\
         main() { println(sat()) }\n",
    );
    let errs = messages(&bad);
    assert!(
        has(&errs, "常量算术表达式溢出"),
        "未标注函数常量溢出应被拒收: {:?}",
        errs
    );

    // 仅含标注函数（无未标注溢出）时不应因常量除溢出报错。
    let ok = parse(
        "@OverflowSaturating\nfunc sat(): Int64 { let a: Int64 = Int64.Min\n return a / -1 }\n\
         main() { println(sat()) }\n",
    );
    assert!(
        !has(&messages(&ok), "常量算术表达式溢出"),
        "标注函数内的常量除溢出应按宏策略接受"
    );
}

/// w123a：元组关系运算（< <= > >=）被拒收，== / != 仍接受。
#[test]
fn w123a_tuple_ordering_rejected_eq_accepted() {
    let bad_lt = parse("main() { let a = (1, 2)\n let b = (1, 3)\n println(a < b) }\n");
    assert!(
        has(&messages(&bad_lt), "invalid binary operator '<'"),
        "元组 '<' 应被拒收"
    );

    let bad_lit = parse("main() { println((1, 2) >= (1, 3)) }\n");
    assert!(
        has(&messages(&bad_lit), "invalid binary operator '>='"),
        "元组字面量 '>=' 应被拒收"
    );

    let ok = parse(
        "main() { let a = (1, 2)\n let b = (1, 2)\n println(a == b)\n println(a != b) }\n",
    );
    assert!(
        !has(&messages(&ok), "invalid binary operator"),
        "元组 == / != 应被接受: {:?}",
        messages(&ok)
    );
}

/// w123a：元组未实现 Hashable，不能作 HashMap 键 / HashSet 元素。
#[test]
fn w123a_tuple_container_key_rejected() {
    let bad_map = parse(
        "import std.collection.*\nmain() { let m = HashMap<(Int64, Int64), Int64>()\n m[(1, 2)] = 5\n println(m.size) }\n",
    );
    assert!(
        has(&messages(&bad_map), "Hashable"),
        "元组作 HashMap 键应被拒收: {:?}",
        messages(&bad_map)
    );

    let bad_set = parse(
        "import std.collection.*\nmain() { let s = HashSet<(Int64, String)>()\n println(s.size) }\n",
    );
    assert!(
        has(&messages(&bad_set), "Hashable"),
        "元组作 HashSet 元素应被拒收: {:?}",
        messages(&bad_set)
    );
}
