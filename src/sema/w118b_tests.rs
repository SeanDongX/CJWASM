//! w118b 回归测试：用户类型相等性运算符语义（cjc 1.0.5 实测）。
//!
//! - struct/class 默认不支持 `==`/`!=`，且 `!=` 不能由 `==` 派生；
//! - class 运算符沿继承链可见；
//! - Option 的 `op_eq` 仅对 `T <: Equatable<T>` 的载荷存在：用户 struct
//!   仅定义 `operator func ==`（未实现 Equatable）时 `Option<T>` 不可比较；
//!   Option<Array<..>> / Option<Unit> 合法，Option<元组> 非法。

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
fn w118b_struct_ne_requires_own_operator() {
    let src = "struct Pt {\n\
         var x: Int64\n\
         public init(x: Int64) { this.x = x }\n\
         public operator func ==(o: Pt): Bool { x == o.x }\n\
         }\n\
         main() { println(Pt(1) != Pt(2)) }\n";
    let errs = messages(&parse(src));
    assert!(
        has(&errs, "结构体类型 'Pt' 默认不支持 != 比较"),
        "仅定义 == 时 != 应拒收: {:?}",
        errs
    );

    let ok = "struct Pt {\n\
         var x: Int64\n\
         public init(x: Int64) { this.x = x }\n\
         public operator func ==(o: Pt): Bool { x == o.x }\n\
         public operator func !=(o: Pt): Bool { x != o.x }\n\
         }\n\
         main() { println(Pt(1) != Pt(2)) }\n";
    let errs = messages(&parse(ok));
    assert!(errs.is_empty(), "同时定义 ==/!= 应合法: {:?}", errs);
}

#[test]
fn w118b_class_equality_requires_operator() {
    let src = "class C {\n\
         var x: Int64\n\
         public init(x: Int64) { this.x = x }\n\
         }\n\
         main() {\n\
         let a = C(1)\n\
         println(a == a)\n\
         println(a != a)\n\
         }\n";
    let errs = messages(&parse(src));
    assert!(
        has(&errs, "invalid binary operator '==' on type 'Class-C'"),
        "无运算符的 class == 应拒收: {:?}",
        errs
    );
    assert!(
        has(&errs, "invalid binary operator '!=' on type 'Class-C'"),
        "无运算符的 class != 应拒收: {:?}",
        errs
    );

    let ok = "open class B {\n\
         var x: Int64\n\
         public init(x: Int64) { this.x = x }\n\
         public operator func ==(o: B): Bool { x == o.x }\n\
         public operator func !=(o: B): Bool { x != o.x }\n\
         }\n\
         class D <: B {\n\
         public init(x: Int64) { super(x) }\n\
         }\n\
         main() {\n\
         let a = D(1)\n\
         println(a == D(1))\n\
         println(a != D(2))\n\
         }\n";
    let errs = messages(&parse(ok));
    assert!(errs.is_empty(), "继承的 class 运算符应可用: {:?}", errs);
}

#[test]
fn w118b_option_payload_requires_equatable() {
    let src = "struct Pt {\n\
         var x: Int64\n\
         public init(x: Int64) { this.x = x }\n\
         public operator func ==(o: Pt): Bool { x == o.x }\n\
         }\n\
         main() {\n\
         let o: Option<Pt> = Some(Pt(1))\n\
         println(o == Some(Pt(1)))\n\
         println(o == Pt(1))\n\
         }\n";
    let errs = messages(&parse(src));
    assert!(
        has(&errs, "Option 载荷未实现 Equatable"),
        "仅定义 == 的用户类型作 Option 载荷应拒收: {:?}",
        errs
    );

    let ok = "struct Pt <: Equatable<Pt> {\n\
         var x: Int64\n\
         public init(x: Int64) { this.x = x }\n\
         public func equals(o: Pt): Bool { x == o.x }\n\
         public operator func ==(o: Pt): Bool { x == o.x }\n\
         public operator func !=(o: Pt): Bool { x != o.x }\n\
         }\n\
         main() {\n\
         let o: Option<Pt> = Some(Pt(1))\n\
         println(o == Some(Pt(1)))\n\
         println(o == Pt(1))\n\
         }\n";
    let errs = messages(&parse(ok));
    assert!(errs.is_empty(), "实现 Equatable 的载荷应合法: {:?}", errs);
}

#[test]
fn w118b_option_builtin_payloads() {
    let src = "main() {\n\
         let oa: Option<Array<Int64>> = Some([1, 2])\n\
         println(oa == Some([1, 2]))\n\
         let ou: Option<Unit> = Some(())\n\
         println(ou == ())\n\
         }\n";
    let errs = messages(&parse(src));
    assert!(
        errs.is_empty(),
        "Option<Array>/Option<Unit> 载荷应合法: {:?}",
        errs
    );

    let tuple = "main() {\n\
         let o: Option<(Int64, Int64)> = Some((1, 2))\n\
         println(o == (1, 2))\n\
         }\n";
    let errs = messages(&parse(tuple));
    assert!(
        has(&errs, "Option 载荷未实现 Equatable"),
        "Option<元组> 应拒收: {:?}",
        errs
    );
}
