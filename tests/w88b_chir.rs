//! w88b 回归：CHIR lowering 隐藏缺口（24 个 conformance 正例曾被静默空函数体掩盖）。
//!
//! 覆盖：捕获分析须含赋值左值、类方法内局部函数继承类上下文、类名形式主构造
//! 函数的成员变量参数字段、元组解构通配符、super 字段写、枚举变体模式绑定、
//! 可选链字段自增/读取、extend static 上下文、无标注局部函数返回类型推断。

use cjwasm::chir::lower_program;

fn lower_ok(src: &str) -> cjwasm::chir::CHIRProgram {
    let mut program = cjwasm::pipeline::parse_source(src).expect("parse ok");
    cjwasm::optimizer::optimize_program(&mut program);
    cjwasm::monomorph::monomorphize_program(&mut program);
    lower_program(&program).expect("lower ok")
}

fn wasm_ok(src: &str) -> Vec<u8> {
    let wasm = cjwasm::pipeline::compile_source_to_wasm(src).expect("compile ok");
    assert_eq!(&wasm[0..4], b"\0asm", "wasm 魔数");
    wasm
}

#[test]
fn test_w88b_capture_assignment_target() {
    // `p = a + b` 的 p 是自由变量（赋值左值），局部函数须按引用捕获。
    let p = lower_ok(
        "main() {\n var p = 0\n func foo(a: Int64, b: Int64) { p = a + b }\n foo(1, 2)\n}",
    );
    let lf = p
        .functions
        .iter()
        .find(|f| f.name.starts_with("__localfn_"))
        .expect("应生成局部函数合成函数");
    assert!(!lf.body.stmts.is_empty(), "合成函数体不应为空（静默占位）");
    // 捕获表应含 p 与 __env 形参。
    assert!(lf.params.iter().any(|x| x.name == "__env"));
}

#[test]
fn test_w88b_local_fn_class_context() {
    // 类方法内局部函数裸写 static 字段 / 实例字段。
    let p = lower_ok(
        "class C {\n static var s = 0\n var t = 0\n \
         func foo() {\n  func bar() { s = 3; t = 4 }\n  bar()\n }\n}\nmain() { C().foo() }",
    );
    let lf = p
        .functions
        .iter()
        .find(|f| f.name.starts_with("__localfn_C_foo_bar"))
        .expect("局部函数合成函数");
    assert!(!lf.body.stmts.is_empty());
}

#[test]
fn test_w88b_ctor_member_param_fields() {
    // 类名形式主构造函数的成员变量参数隐式成为字段，init 体内可写。
    let p = lower_ok(
        "class A {\n A(public var x: Int64) {}\n init() { x = 7 }\n}\nmain() { let a = A(); println(a.x) }",
    );
    let init = p
        .functions
        .iter()
        .find(|f| f.name == "__A_init")
        .expect("__A_init");
    assert!(!init.body.stmts.is_empty());
}

#[test]
fn test_w88b_tuple_wildcard_and_variant_deconstruction() {
    wasm_ok("main() { var a = 0; (_, a) = (1, 2); println(a) }");
    wasm_ok("enum E { C(Int64) }\nmain() { var C(c) = C(16); c++; println(c) }");
}

#[test]
fn test_w88b_super_field_and_extend_static() {
    wasm_ok(
        "open class A { var x = 1 }\nclass B <: A { func f() { super.x = 9 } }\n\
         main() { let b = B(); b.f(); println(b.x) }",
    );
    wasm_ok(
        "class Foo { static var p = 0 }\nextend Foo { static func setP(v: Int64) { p = v } }\n\
         main() { Foo.setP(5); println(Foo.p) }",
    );
}

#[test]
fn test_w88b_optional_chain_field_incr() {
    wasm_ok(
        "class S { var x = 0 }\nmain() { var m: ?S = S(); m?.x++; println(m?.x ?? 9) }",
    );
}

#[test]
fn test_w88b_local_fn_return_inference() {
    // 无标注局部函数：return 局部变量 / 末尾表达式均须推断出 Int64。
    let p = lower_ok(
        "main() {\n func local(x: Bool) { var z = 1; if (x) { z++ }; return z }\n println(local(true))\n}",
    );
    let lf = p
        .functions
        .iter()
        .find(|f| f.name.starts_with("__localfn_"))
        .expect("局部函数合成函数");
    assert_eq!(lf.return_ty, cjwasm::ast::Type::Int64);
}

#[test]
fn test_w88b_hidden_gap_examples_compile() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/examples");
    let mut names: Vec<_> = std::fs::read_dir(&dir)
        .expect("tests/examples")
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("w88b_hidden_gap_") && n.ends_with(".cj"))
        .collect();
    names.sort();
    assert!(!names.is_empty(), "应存在 w88b_hidden_gap_*.cj 示例");
    for n in names {
        let src = std::fs::read_to_string(dir.join(&n)).expect("read example");
        let wasm = cjwasm::pipeline::compile_source_to_wasm(&src)
            .unwrap_or_else(|e| panic!("{} 应编译成功: {}", n, e));
        assert_eq!(&wasm[0..4], b"\0asm", "{} wasm 魔数", n);
    }
}

#[test]
fn test_w88b_lower_error_not_silent() {
    // lowering 失败必须上报错误，不得降级为空函数体。
    let err = cjwasm::pipeline::compile_source_to_wasm(
        "main() { __nonexistent_var__ = 1 }",
    )
    .expect_err("应报 lowering 错误");
    assert!(
        err.contains("__nonexistent_var__") || err.contains("lower_function"),
        "错误应包含原错误信息: {}",
        err
    );
}
