//! w119a 回归测试：运算符/捕获边界 followups（cjc 1.0.5 实测）。
//!
//! - λ 捕获外层可变变量（含经被调用局部函数/嵌套 λ 的传递捕获）只能被直接调用；
//! - 用户类型下标运算符按 get/set 形态决议（有 getter 才允许读）；
//! - 跨用户类型 `==`/`!=` 按逐签名决议（接收者侧签名须匹配另一操作数类型）。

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
fn w119a_lambda_mutable_capture_needs_direct_call() {
    let assigned = "main() {\n\
         var total = 0\n\
         let f = { n: Int64 => total + n }\n\
         println(f(1))\n\
         }\n";
    let errs = messages(&parse(assigned));
    assert!(
        has(&errs, "lambda capturing mutable variables needs to be called directly"),
        "捕获可变变量的 λ 赋值给变量应拒收: {:?}",
        errs
    );

    let as_arg = "func take(f: (Int64) -> Int64): Int64 { f(1) }\n\
         main() {\n\
         var total = 0\n\
         println(take({ n: Int64 => total + n }))\n\
         }\n";
    let errs = messages(&parse(as_arg));
    assert!(
        has(&errs, "lambda capturing mutable variables needs to be called directly"),
        "捕获可变变量的 λ 作为实参应拒收: {:?}",
        errs
    );

    let direct = "main() {\n\
         var total = 0\n\
         println({ n: Int64 => total = total + n; total }(3))\n\
         }\n";
    let errs = messages(&parse(direct));
    assert!(
        !has(&errs, "lambda capturing mutable variables"),
        "直接调用捕获可变变量的 λ 应合法: {:?}",
        errs
    );
}

#[test]
fn w119a_lambda_transitive_capture_via_local_fn() {
    let called = "main() {\n\
         var total = 0\n\
         let f = { n: Int64 =>\n\
         func add(x: Int64): Int64 { total = total + x; total }\n\
         add(n)\n\
         }\n\
         println(f(2))\n\
         }\n";
    let errs = messages(&parse(called));
    assert!(
        has(&errs, "lambda captured a mutable variable transitively"),
        "经被调用局部函数传递捕获的 λ 赋值应拒收: {:?}",
        errs
    );

    // 未被调用的局部函数不构成传递捕获（cjc 1.0.5 实测 m11）。
    let uncalled = "main() {\n\
         var total = 0\n\
         let f = { n: Int64 =>\n\
         func add(x: Int64): Int64 { total = total + x; total }\n\
         0\n\
         }\n\
         }\n";
    let errs = messages(&parse(uncalled));
    assert!(
        !has(&errs, "lambda capturing mutable variables")
            && !has(&errs, "lambda captured a mutable variable transitively"),
        "未被调用局部函数的捕获不应使 λ 拒收: {:?}",
        errs
    );
}

#[test]
fn w119a_lambda_method_local_capture_rejected() {
    let src = "class C {\n\
         func m(): Int64 {\n\
         var local = 0\n\
         let f = { n: Int64 => local + n }\n\
         f(1)\n\
         }\n\
         }\n\
         main() { println(C().m()) }\n";
    let errs = messages(&parse(src));
    assert!(
        has(&errs, "lambda capturing mutable variables needs to be called directly"),
        "方法内局部可变捕获的 λ 赋值应拒收: {:?}",
        errs
    );

    // 捕获字段（经 this 访问）不属于可变局部变量捕获，cjc 允许。
    let field = "class C {\n\
         var total: Int64 = 10\n\
         func m(): Int64 {\n\
         let f = { n: Int64 => total + n }\n\
         f(5)\n\
         }\n\
         }\n\
         main() { println(C().m()) }\n";
    let errs = messages(&parse(field));
    assert!(errs.is_empty(), "捕获字段的 λ 应合法: {:?}", errs);
}

#[test]
fn w119a_index_operator_per_form_resolution() {
    let set_only_read = "class Box {\n\
         var d: Array<Int64>\n\
         public init() { d = Array<Int64>(4, repeat: 0) }\n\
         public operator func [](i: Int64, value!: Int64): Unit { d[i] = value }\n\
         }\n\
         main() {\n\
         let b = Box()\n\
         b[0] = 5\n\
         println(b[0])\n\
         }\n";
    let errs = messages(&parse(set_only_read));
    assert!(
        has(&errs, "invalid subscript operator [] on type 'Class-Box'"),
        "仅有 setter 时读取下标应拒收: {:?}",
        errs
    );

    let no_op_read = "class Box {\n\
         var d: Array<Int64>\n\
         public init() { d = Array<Int64>(4, repeat: 0) }\n\
         }\n\
         main() {\n\
         let b = Box()\n\
         println(b[0])\n\
         }\n";
    let errs = messages(&parse(no_op_read));
    assert!(
        has(&errs, "invalid subscript operator [] on type 'Class-Box'"),
        "无下标运算符时读取应拒收: {:?}",
        errs
    );

    let both = "class Box {\n\
         var d: Array<Int64>\n\
         public init() { d = Array<Int64>(4, repeat: 0) }\n\
         public operator func [](i: Int64): Int64 { d[i] }\n\
         public operator func [](i: Int64, value!: Int64): Unit { d[i] = value }\n\
         }\n\
         main() {\n\
         let b = Box()\n\
         b[0] = 5\n\
         println(b[0])\n\
         }\n";
    let errs = messages(&parse(both));
    assert!(errs.is_empty(), "get/set 齐全时下标应合法: {:?}", errs);

    // 仅有 getter 时写入由 expr_check 的 4.23(15) 拒收（既有行为保持）。
    let get_only_write = "class Box {\n\
         var d: Array<Int64>\n\
         public init() { d = Array<Int64>(4, repeat: 0) }\n\
         public operator func [](i: Int64): Int64 { d[i] }\n\
         }\n\
         main() {\n\
         let b = Box()\n\
         b[0] = 5\n\
         }\n";
    let errs = messages(&parse(get_only_write));
    assert!(
        has(&errs, "未定义 set 形态的 [] 运算符"),
        "仅有 getter 时写入应拒收: {:?}",
        errs
    );
}

#[test]
fn w119a_cross_type_operator_signature_resolution() {
    let matching = "struct A {\n\
         let v: Int64\n\
         init(v: Int64) { this.v = v }\n\
         operator func ==(o: B): Bool { v == o.v }\n\
         }\n\
         struct B {\n\
         let v: Int64\n\
         init(v: Int64) { this.v = v }\n\
         }\n\
         main() { println(A(1) == B(1)) }\n";
    let errs = messages(&parse(matching));
    assert!(errs.is_empty(), "签名匹配的跨类型 == 应合法: {:?}", errs);

    let mismatch = "struct A {\n\
         let v: Int64\n\
         init(v: Int64) { this.v = v }\n\
         operator func ==(o: A): Bool { v == o.v }\n\
         }\n\
         struct B {\n\
         let v: Int64\n\
         init(v: Int64) { this.v = v }\n\
         operator func ==(o: B): Bool { v == o.v }\n\
         }\n\
         main() { println(A(1) == B(1)) }\n";
    let errs = messages(&parse(mismatch));
    assert!(
        has(&errs, "invalid binary operator '==' on type 'A' and 'B'"),
        "两侧签名均不匹配的跨类型 == 应拒收: {:?}",
        errs
    );

    // 只有 == 时 != 不能用（即便签名匹配）。
    let ne_missing = "struct A {\n\
         let v: Int64\n\
         init(v: Int64) { this.v = v }\n\
         operator func ==(o: B): Bool { v == o.v }\n\
         }\n\
         struct B {\n\
         let v: Int64\n\
         init(v: Int64) { this.v = v }\n\
         }\n\
         main() { println(A(1) != B(1)) }\n";
    let errs = messages(&parse(ne_missing));
    assert!(
        has(&errs, "invalid binary operator '!=' on type 'A' and 'B'"),
        "未定义签名的 != 应拒收: {:?}",
        errs
    );

    let via_extend = "struct A {\n\
         let v: Int64\n\
         init(v: Int64) { this.v = v }\n\
         }\n\
         struct B {\n\
         let v: Int64\n\
         init(v: Int64) { this.v = v }\n\
         }\n\
         extend A { operator func ==(o: B): Bool { v == o.v } }\n\
         main() { println(A(1) == B(1)) }\n";
    let errs = messages(&parse(via_extend));
    assert!(errs.is_empty(), "extend 提供签名匹配运算符应合法: {:?}", errs);
}
