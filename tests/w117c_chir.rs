//! w117c 回归：extended 面两处语义修复。
//!
//! 1. 无类型标注的顶层 `let/var` 以元组/数组字面量初始化时，应登记为聚合类型
//!    （而非占位 Int64），使后续再赋值不再被误判为「Int64 赋元组/数组」
//!    （03_03_02_02_a01 正例）。
//! 2. 3.2.3.1(4)「顶层变量须先定义后使用」只在**同一源文件**内生效：
//!    跨文件的顶层变量在整包可见，不受声明顺序限制（03_02_03_01 a02/a03 正例）。

use cjwasm::pipeline::{
    compile_source_to_wasm, finalize_program, merge_programs, parse_source_ast,
};

fn compile_ok(src: &str) -> Vec<u8> {
    compile_source_to_wasm(src).unwrap_or_else(|e| panic!("应编译成功: {}", e))
}

fn finalize_multi(main_src: &str, aux_src: &str) -> Result<(), String> {
    let main = parse_source_ast(main_src).expect("main parse ok");
    let aux = parse_source_ast(aux_src).expect("aux parse ok");
    // main 先于 aux 合并：main 中的初始化式引用 aux 的顶层变量属于跨文件引用。
    let mut merged = merge_programs(vec![main, aux]);
    finalize_program(&mut merged)
}

#[test]
fn w117c_global_tuple_reassign() {
    let wasm = compile_ok(
        "var g = (1.1, 2.2)\nmain() {\n    g = (3.3, 4.4)\n    println(g[1])\n}\n",
    );
    assert!(wasm.len() >= 8);
}

#[test]
fn w117c_global_array_reassign() {
    let wasm = compile_ok(
        "var a = [1, 2, 3]\nmain() {\n    a = [4, 5]\n    println(a[0])\n}\n",
    );
    assert!(wasm.len() >= 8);
}

#[test]
fn w117c_same_file_forward_ref_rejected() {
    // 同文件内先使用后声明仍非法（3.2.3.1(4)）。
    let err = compile_source_to_wasm("let x = y\nlet y = 1\nmain() { println(x) }\n")
        .expect_err("同文件前向引用应被拒绝");
    assert!(
        err.contains("3.2.3.1(4)") || err.contains("其后才声明") || err.contains("之前被使用"),
        "应报前向引用: {}",
        err
    );
}

#[test]
fn w117c_cross_file_forward_ref_allowed() {
    // main 中的 x 引用 aux 中的 y（aux 后合并）：跨文件合法。
    let r = finalize_multi("let x = y\nmain() { println(x) }\n", "let y = 1\n");
    assert!(r.is_ok(), "跨文件前向引用应通过: {:?}", r.err());
}

#[test]
fn w117c_cross_file_init_cycle_rejected() {
    // 两文件相互依赖对方的顶层变量 → 无法确定初始化顺序，应拒绝（3.3.2.2(9)）。
    let err = finalize_multi("let a = b\nmain() { println(a) }\n", "let b = a\n")
        .expect_err("跨文件循环初始化依赖应被拒绝");
    assert!(err.contains("循环依赖"), "应报循环依赖: {}", err);
}
