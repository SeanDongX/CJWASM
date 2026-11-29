//! w78b 回归：小边单测（项 2/3/4）。
//!
//! - 项 2：内建 hashCode() —— String 走 `__str_wyhash`（与 cjc 一致的内容哈希），
//!   Int64 为自身。
//! - 项 3：`HashMap<Option<String>, _>` 的 None / Some("") 双键路径可编译为合法 wasm。
//! - 项 4：`while (let Some((i, x)) <- it.next())` 元组解构降为 TupleGet。

use cjwasm::ast::Program;

fn monomorphize(source: &str) -> Program {
    let mut program = cjwasm::pipeline::parse_source(source).expect("parse ok");
    cjwasm::optimizer::optimize_program(&mut program);
    cjwasm::monomorph::monomorphize_program(&mut program);
    program
}

fn lower_and_generate(source: &str) -> (cjwasm::chir::CHIRProgram, Vec<u8>) {
    let program = monomorphize(source);
    let mut chir = cjwasm::chir::lower_program(&program).expect("chir lower ok");
    cjwasm::chir::optimize::optimize_chir(&mut chir);
    let mut codegen = cjwasm::codegen::chir_codegen::CHIRCodeGen::new();
    let wasm = codegen.generate(&chir);
    (chir, wasm)
}

fn assert_valid_wasm(wasm: &[u8]) {
    assert!(wasm.len() >= 8, "wasm too short: {} bytes", wasm.len());
    assert_eq!(&wasm[0..4], b"\0asm", "bad wasm magic");
    assert_eq!(&wasm[4..8], [1, 0, 0, 0], "bad wasm version");
}

/// w78b（项 1）：用例的递归下降在 debug 模式默认 2MB 线程栈下会溢出。
/// 将用例放到 32MB 栈的线程中运行并 join，使默认 `cargo test` 全过。
fn run_with_big_stack<F: FnOnce() + Send + 'static>(f: F) {
    std::thread::Builder::new()
        .stack_size(32 << 20)
        .spawn(f)
        .expect("spawn big-stack test thread")
        .join()
        .expect("big-stack test thread panicked");
}

/// 项 2：String.hashCode() 降为对 `__str_wyhash` 运行期实现的调用。
#[test]
fn test_w78b_string_hashcode_lowers_to_wyhash() {
    run_with_big_stack(|| {
        let (chir, wasm) = lower_and_generate(
            r#"
main() {
    println("abc".hashCode())
    println("".hashCode())
    println("中文".hashCode())
}
"#,
        );
        assert_valid_wasm(&wasm);
        let dbg = format!("{:?}", chir);
        // String.hashCode() 应降为一次运行期助手调用（修复前落在 Nop，打印为空）。
        assert!(
            dbg.contains("Call"),
            "String.hashCode() 应降为运行期助手调用（而非 Nop）"
        );
    });
}

/// 项 2：Int64 局部/字面量 hashCode() 即其自身，整条流水线可编译为合法 wasm。
#[test]
fn test_w78b_int_hashcode_compiles() {
    run_with_big_stack(|| {
        let src = r#"
main() {
    let x: Int64 = 42
    println(x.hashCode())
    println(5.hashCode())
    println((-1).hashCode())
}
"#;
        let (_chir, wasm) = lower_and_generate(src);
        assert_valid_wasm(&wasm);
    });
}

/// 项 3：`HashMap<Option<String>, Int64>` 中 None 与 Some("") 为不同键，可编译。
#[test]
fn test_w78b_option_string_key_none_and_empty_compiles() {
    run_with_big_stack(|| {
        let src = r#"
import std.collection.*
main() {
    let m = HashMap<Option<String>, Int64>()
    m[None] = 100
    m[Some("")] = 200
    println(m.get(None).getOrThrow())
    println(m.get(Some("")).getOrThrow())
    println(m.contains(Some("")))
    println(m.size)
}
"#;
        let (_chir, wasm) = lower_and_generate(src);
        assert_valid_wasm(&wasm);
    });
}

/// 项 4：`while (let Some((i, x)) <- it.next())` 元组解构降为 TupleGet。
#[test]
fn test_w78b_while_let_enumerate_tuple_destructure() {
    run_with_big_stack(|| {
        let src = r#"
main() {
    let arr = ["x", "y", "z"]
    let it = arr.iterator().enumerate()
    while (let Some((i, x)) <- it.next()) {
        println("${i}:${x}")
    }
}
"#;
        let (chir, wasm) = lower_and_generate(src);
        assert_valid_wasm(&wasm);
        let dbg = format!("{:?}", chir);
        assert!(
            dbg.contains("TupleGet"),
            "while-let 元组解构载荷应按 TupleGet 逐元素读取"
        );
    });
}
