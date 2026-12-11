//! w245a 单元测试：四类 cjc 拒绝写法的编译期检查。
//!
//! 1. 二元运算符操作数类型与全部重载都不匹配；
//! 2. println/print 输出未实现 ToString 的用户类/元组/Any；
//! 3. 前缀 `~`（仓颉无此运算符）；
//! 4. 把属性当方法调用。

use super::validate_program;

fn messages(source: &str) -> Vec<String> {
    let program = crate::pipeline::parse_source_ast(source).expect("语法解析应成功");
    match validate_program(&program) {
        Ok(()) => Vec::new(),
        Err(errs) => errs.into_iter().map(|e| e.message).collect(),
    }
}

fn rejects(source: &str, needle: &str) -> bool {
    messages(source).iter().any(|m| m.contains(needle))
}

#[test]
fn w245a_binary_operand_mismatch() {
    // 用户类与整数、字符串与整数、BigInt、时间类型。
    assert!(rejects("class C {}\nmain() { println(C() + 1) }", "二元运算符"));
    assert!(rejects("main() { println(\"a\" + 1) }", "二元运算符"));
    assert!(rejects(
        "import std.math.numeric.*\nmain() { println(BigInt(3) + 2) }",
        "二元运算符"
    ));
    assert!(rejects(
        "import std.math.numeric.*\nmain() { println(BigInt(3) < 4) }",
        "二元运算符"
    ));
    assert!(rejects(
        "import std.math.numeric.*\nmain() { println(BigInt(6) & 3) }",
        "二元运算符"
    ));
    assert!(rejects(
        "import std.time.*\nmain() { println(Duration.second + 1) }",
        "二元运算符"
    ));
}

#[test]
fn w245a_binary_operand_accepts_valid_overloads() {
    // 用户声明重载、内建同型运算、Int64 * Duration、字面量适配。
    let user = "class P {\n let x: Int64\n init(x: Int64) { this.x = x }\n\
                operator func +(o: Int64): P { P(this.x + o) }\n}\n\
                main() { println((P(1) + 2).x) }";
    assert!(!rejects(user, "二元运算符"), "用户重载不应误报");
    for src in [
        "main() { println(1 + 2) }",
        "main() { let x: UInt8 = 1\n println(x + 2) }",
        "main() { println(\"a\" + \"b\") }",
        "main() { println(\"ab\" * 3) }",
        "main() { let n: Int64 = 2\n println(\"ab\" * n) }",
        "main() { println(1 << 2) }",
        "main() { println(true && false) }",
        "import std.time.*\nmain() { println(Duration.second * 2) }",
        "import std.time.*\nmain() { println(2.0 * Duration.second) }",
        "import std.time.*\nmain() { println(Duration.second * 2.5) }",
        // 官方 std.core 的混合整型扩展重载。
        "main() { let a: Int64 = 9\n let b: UInt32 = 2\n println(a - b) }",
        "main() { let a: UInt64 = 9\n let b: UInt32 = 2\n println(a * b) }",
        "main() { let a: UInt32 = 9\n let b: UInt64 = 2\n println(a * b) }",
        "import std.time.*\nmain() { println(2 * Duration.second) }",
        "import std.time.*\nmain() { println(Duration.second + Duration.minute) }",
    ] {
        assert!(!rejects(src, "二元运算符"), "不应误报: {}", src);
    }
}

#[test]
fn w245a_print_requires_tostring() {
    assert!(rejects("main() { println((1, 2)) }", "ToString"));
    assert!(rejects("class C {}\nmain() { println(C()) }", "ToString"));
    assert!(rejects("main() { let a: Any = 7\n println(a) }", "ToString"));
    assert!(rejects("class C {}\nmain() { print(C()) }", "ToString"));
}

#[test]
fn w245a_print_accepts_printable_types() {
    for src in [
        "main() { println(1) }",
        "main() { println(\"x\") }",
        "main() { println(true) }",
        "main() { println(Some(1)) }",
        "main() { println([1, 2]) }",
        "main() { println(()) }",
        "class C {\n public func toString(): String { \"c\" }\n}\nmain() { println(C()) }",
        "class C <: ToString {\n public func toString(): String { \"c\" }\n}\nmain() { println(C()) }",
        "@Derive[ToString]\nclass C {\n let x: Int64\n init(x: Int64) { this.x = x }\n}\nmain() { println(C(1)) }",
    ] {
        assert!(!rejects(src, "ToString 接口"), "不应误报: {}", src);
    }
}

#[test]
fn w245a_rejects_prefix_bitnot() {
    assert!(rejects("main() { println(~5) }", "按位取反前缀运算符"));
}

#[test]
fn w245a_rejects_property_as_method() {
    let user = "class C { var x: Int64 = 1 }\nmain() { println(C().x()) }";
    assert!(rejects(user, "属性/字段"));
    assert!(rejects(
        "import std.math.numeric.*\nmain() { println(BigInt(-7).bitLen()) }",
        "属性/字段"
    ));
    assert!(rejects(
        "main() { let r = 1..3\n println(r.start()) }",
        "属性/字段"
    ));
}

#[test]
fn w245a_accepts_property_and_method_forms() {
    for src in [
        "class C { var x: Int64 = 1 }\nmain() { let c = C()\n println(c.x) }",
        "class C { func f(): Int64 { 3 } }\nmain() { println(C().f()) }",
        "main() { let r = 1..3\n println(r.start + r.end) }",
        "main() { println(\"abc\".size) }",
        "main() { println([1, 2].size) }",
    ] {
        assert!(!rejects(src, "属性/字段"), "不应误报: {}", src);
    }
}
