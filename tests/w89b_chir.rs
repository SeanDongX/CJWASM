//! w89b 回归：w88b 隐藏 lowering 缺口暴露的下游运行期缺口。
//!
//! 覆盖：无类型标注字段的初始化值类型推断、同名不同 arity 重载（op_index
//! 读写）的独立返回类型、可选调用结果字段赋值、方法结果下标复合赋值、
//! 运算符下标复合赋值、默认构造继承链字段初始化、函数组合 λ 形参类型。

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
fn test_w89b_untyped_field_type_inferred() {
    // `var x = 0` 无类型标注字段须按默认值推断为 Int64（此前占位 I32，
    // 有返回标注的方法以该字段为末尾表达式时 i32/i64 失配 → 非法 wasm）。
    let p = lower_ok("class C { var x = 0 }\nmain() { println(C().x) }");
    let c = p.functions.iter().find(|f| f.name.starts_with("__C_init")).expect("init");
    assert!(!c.body.stmts.is_empty());
    // 编译通过即说明字段宽度与读取一致。
    wasm_ok("class C { var x = 0 }\nmain() { println(C().x) }");
}

#[test]
fn test_w89b_op_index_arity_return_types() {
    // 同名不同 arity 的 operator 重载（getter/setter）不得共用按名推断的返回类型。
    let p = lower_ok(
        "open class C {\n var x = 0\n operator func[](i: Int64): Int64 { x }\n \
         operator func[](i: Int64, value!: Int64) { x = i + value }\n}\n\
         class D <: C { func g() { this } }\n\
         main() { var d = D(); d.g()[3] %= 4; d[5] *= 2 }",
    );
    let getter = p.functions.iter().filter(|f| f.name == "C.op_index").collect::<Vec<_>>();
    assert!(getter.len() >= 2, "应有 getter 与 setter 两个重载");
    assert!(getter.iter().any(|f| matches!(f.return_ty, cjwasm::ast::Type::Int64)));
    assert!(getter.iter().any(|f| matches!(f.return_ty, cjwasm::ast::Type::Unit)));
}

#[test]
fn test_w89b_optional_call_field_assign() {
    // `f?(args).field = v` —— 可选函数值调用的结果字段赋值。
    wasm_ok(
        "class Box { var v = 0 }\nfunc makeBox(x: Int64) { Box() }\n\
         main() { var f: ?(Int64) -> Box = makeBox; f?(1).v = 9 }",
    );
}

#[test]
fn test_w89b_method_result_index_compound() {
    // `obj.g()[i] %= v` —— 调用结果的 operator [] 复合赋值。
    wasm_ok(
        "open class C {\n var x = 0\n operator func[](i: Int64): Int64 { x }\n \
         operator func[](i: Int64, value!: Int64) { x = i + value }\n}\n\
         class D <: C { func g() { return this } }\n\
         main() { var d = D(); d.g()[123] %= 321 }",
    );
}

#[test]
fn test_w89b_default_ctor_inherits_field_init() {
    // 无自有 init 的子类默认构造沿继承链执行父类字段初始化器。
    let p = lower_ok(
        "open class P { var year = 2023 }\nclass Q <: P {}\nmain() { println(Q().year) }",
    );
    let q_init = p
        .functions
        .iter()
        .find(|f| f.name == "__Q_init")
        .expect("应为子类合成默认构造");
    assert!(!q_init.body.stmts.is_empty(), "子类默认构造须包含父类字段初始化");
}

#[test]
fn test_w89b_composition_lambda_param_type() {
    // `a ~> b` 脱糖 λ 的未注解形参按被调函数签名推断为 Int64。
    let p = lower_ok(
        "func add5(x: Int64) { x + 5 }\nfunc sqr(x: Int64) { x * x }\n\
         main() { var f = add5 ~> sqr; println(f(1)) }",
    );
    let lam = p
        .functions
        .iter()
        .find(|f| f.name.starts_with("__lambda_"))
        .expect("组合应生成合成 λ");
    // __env + 一个 Int64 形参。
    assert_eq!(lam.params.len(), 2);
    assert_eq!(lam.params[1].ty, cjwasm::ast::Type::Int64);
}

#[test]
fn test_w89b_example_compiles() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/examples/w89b_runtime_gaps.cj");
    let src = std::fs::read_to_string(&path).expect("read example");
    let wasm = cjwasm::pipeline::compile_source_to_wasm(&src).expect("示例应编译");
    assert_eq!(&wasm[0..4], b"\0asm");
}
