//! w243a 单元测试：内建类型未知成员检查（接收者静态类型明确时）。

use super::validate_program;

fn parse(source: &str) -> crate::ast::Program {
    crate::pipeline::parse_source_ast(source).expect("语法解析应成功")
}

fn messages(source: &str) -> Vec<String> {
    match validate_program(&parse(source)) {
        Ok(()) => Vec::new(),
        Err(errs) => errs.into_iter().map(|e| e.message).collect(),
    }
}

fn rejects(source: &str) -> bool {
    messages(source)
        .iter()
        .any(|m| m.contains("不存在成员"))
}

#[test]
fn w243a_rejects_unknown_numeric_method() {
    assert!(rejects("main() { println(Int64(12).gcd(18)) }"));
    assert!(rejects("main() { println(5.foo()) }"));
    assert!(rejects("main() { println(Int64.gcd(12, 18)) }"));
    assert!(rejects("main() { println(Int64(5).bar) }"));
}

#[test]
fn w243a_rejects_unknown_builtin_members() {
    assert!(rejects("main() { println(\"abc\".foo()) }"));
    assert!(rejects("main() { println(true.foo()) }"));
    assert!(rejects("main() { println((1..10).foo()) }"));
    assert!(rejects("main() { println([1, 2].foo()) }"));
    assert!(rejects("main() { println(Option<Int64>.None.foo()) }"));
    assert!(rejects("main() { println((1, 2).foo()) }"));
    assert!(rejects(
        "enum E { | A | B }\nmain() { println(E.A.foo()) }"
    ));
}

#[test]
fn w243a_accepts_known_members_and_user_extensions() {
    // 常见合法成员不误报。
    for src in [
        "main() { println(Int64(12).toString()) }",
        "main() { println(Int64(3).compare(5)) }",
        "main() { println(Int64.Max) }",
        "main() { println(\"abc\".isEmpty()) }",
        "main() { println(\"abc\".size) }",
        "main() { println([1, 2].isEmpty()) }",
        "main() { println([1, 2].contains(2)) }",
        "main() { println((1..10).isEmpty()) }",
        "main() { println(Option<Int64>.Some(3).isSome()) }",
        "main() { let t: (Int64, Int64) = (1, 2)\n println(t[0]) }",
        "enum E { | A }\nmain() { println(E.A.toString()) }",
    ] {
        assert!(!rejects(src), "不应误报: {}", src);
    }
    // 程序内 extend 给内建类型添加的成员必须被认作存在。
    let ext = "extend Int64 {\n  public func triple(): Int64 { this * 3 }\n}\n\
               main() { println(5.triple()) }";
    assert!(!rejects(ext), "extend 成员不应误报");
    // 别名扩展。
    let alias = "type MyType = Int64\n\
                 extend MyType { func foo(): Unit {} }\n\
                 main() { let x: MyType = 12\n println(x.toString()) }";
    assert!(!rejects(alias), "别名扩展不应误报");
}
