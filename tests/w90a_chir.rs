//! w90a 回归：Array / Range / Tuple 结构相等（Assert.equals 深比较基础）。
//!
//! 覆盖 g10/g14：`Assert.equals` 在 checked 模式下对容器操作数此前一律 i64
//! 强转比较堆指针（等价容器地址不同 → 恒判为不等 → 误 trap）；Range 的
//! `==`/`!=` 也从未走结构化比较。本文件锁定：
//!  1. Range `==` 按 start/end/step/inclusive 四字段结构化比较；
//!  2. checked 下 `Assert.equals` 对 Array/Range 不误 trap（lowering 不报错即可）；
//!  3. 容器 `==`、`(`) 组合可正常编译。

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
fn test_w90a_range_eq_structural() {
    // Range 相等必须按四字段（start/end/step/inclusive）逐项比较，而不能退化为
    // 指针比较。结构化比较以 LogicalAnd 串联四个 i64 字段的 Eq。
    let p = lower_ok(
        "main() { let a = 1..10:2\n let b = 1..10:2\n println(a == b) }",
    );
    let main = p
        .functions
        .iter()
        .find(|f| f.name == "main")
        .expect("main 函数");
    let dbg = format!("{:?}", main.body);
    assert!(
        dbg.contains("LogicalAnd"),
        "Range == 应为四字段结构化比较（含逻辑与），而非指针比较"
    );
    assert!(dbg.contains("offset: 24"), "Range 比较须覆盖 inclusive 字段（offset 24）");
}

#[test]
fn test_w90a_assert_equals_array_no_trap() {
    // checked 下 `Assert.equals(Array, Array)` 走结构化比较（若仍为指针比较，
    // lowering 会生成 `if (!ptr_eq) unreachable`，此处仅要求 lowering/codegen
    // 正常产出，具体运行期正确性由 tests/examples/w90a_assert_deep.cj 覆盖）。
    wasm_ok(
        "class Assert { static func equals<T>(a: T, b: T) where T <: Equatable<T> {} }\n\
         main() { Assert.equals([1, 2, 3], [1, 2, 3]) }",
    );
}

#[test]
fn test_w90a_assert_equals_range_no_trap() {
    wasm_ok(
        "class Assert { static func equals<T>(a: T, b: T) where T <: Equatable<T> {} }\n\
         main() { Assert.equals(1..10:2, 1..10:2) }",
    );
}

#[test]
fn test_w90a_container_eq_compiles() {
    wasm_ok(
        "main() { println([1, 2] == [1, 2]); println((1, 2) == (1, 2)); \
         println((1..3:1) == (1..3:1)) }",
    );
}
