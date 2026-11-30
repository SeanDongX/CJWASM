//! w100b 回归：S1 负例（04_23 多元赋值 + 类型别名 / Object / 浮点后缀）sema 严格化。
//!
//! 对应 conformance S1 负例 04_expressions/23_assignment_expressions/a30 的 11 例：
//!   - `var v: Float16; (v, _) = (1.0f64, 1)`：带后缀浮点字面量必须有确定类型，
//!     不能折叠为可适配任意浮点的 FloatLit（cjc: mismatched types）；
//!   - `var v: Tuple; (v, _) = (1i32, 1)`：跨文件类型别名须解析到真实元组类型，
//!     逐元素判定 `Int32` 不能赋给 `Int64`；
//!   - `var v: Object; (v, _) = (1.0f32, 1)`：`Object` 是类层根类型，值类型不可赋。
//!
//! 同时锁定正向面：合法同类赋值与 class 实例赋给 Object 必须继续通过
//! （见 tests/examples/w100b_sema_strict.cj）。

use cjwasm::pipeline::{
    compile_source_to_wasm, finalize_program, merge_programs, parse_source_ast,
};

fn compile_ok(src: &str) -> Vec<u8> {
    compile_source_to_wasm(src).unwrap_or_else(|e| panic!("应编译成功: {}", e))
}

fn compile_err(src: &str) -> String {
    compile_source_to_wasm(src).expect_err("应被拒绝")
}

/// 多文件：aux 定义类型别名，main 使用；合并后统一语义校验。
fn finalize_multi(aux: &str, main: &str) -> Result<(), String> {
    let aux = parse_source_ast(aux).expect("aux parse ok");
    let main = parse_source_ast(main).expect("main parse ok");
    let mut merged = merge_programs(vec![aux, main]);
    finalize_program(&mut merged)
}

#[test]
fn test_w100b_float_suffix_literal_multi_assign() {
    // 1.0f64 : Float64 不能赋给 Float16 元素（cjc: mismatched types）。
    let err = compile_err(
        "main() {\n var v : Float16\n (v, _) = (1.0f64, 1)\n return 0\n}",
    );
    assert!(
        err.contains("多元赋值") || err.contains("赋值"),
        "应报多元赋值类型不匹配: {}",
        err
    );
}

#[test]
fn test_w100b_object_rejects_value_type() {
    // Object 是类层根类型，值类型字面量不可赋（cjc: cannot convert literal）。
    let err = compile_err(
        "main() {\n var v : Object\n (v, _) = (1.0f32, 1)\n return 0\n}",
    );
    assert!(
        err.contains("多元赋值") || err.contains("赋值"),
        "应报多元赋值类型不匹配: {}",
        err
    );
    // 单个赋值同样要拒绝。
    let err2 = compile_err("main() {\n var o : Object = 1i32\n return 0\n}");
    assert!(
        err2.contains("赋值") || err2.contains("不匹配") || err2.contains("类型"),
        "Object 不应接受值类型初始化: {}",
        err2
    );
}

#[test]
fn test_w100b_cross_file_alias_multi_assign() {
    // aux 中 `type Tuple = (Int64, Int64)`，main 的 `var v: Tuple` 须解析为元组，
    // 从而 `(v, _) = (1i32, 1)` 的 Int32 不能赋给 Int64 元素。
    let err = finalize_multi(
        "type Tuple = (Int64, Int64)",
        "main() {\n var v : Tuple\n (v, _) = (1i32, 1)\n return 0\n}",
    )
    .expect_err("跨文件别名应解析并拒绝元素类型不匹配");
    assert!(
        err.contains("多元赋值") || err.contains("不匹配"),
        "应报多元赋值类型不匹配: {}",
        err
    );
}

#[test]
fn test_w100b_cross_file_alias_valid_still_ok() {
    // 合法形态不误伤：别名解析后同类型元组赋值仍通过。
    finalize_multi(
        "type Pair = (Int64, Int64)",
        "main() {\n var p : Pair = (1, 2)\n return 0\n}",
    )
    .expect("合法别名赋值应通过");
}

#[test]
fn test_w100b_example_compiles() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/examples/w100b_sema_strict.cj");
    let src = std::fs::read_to_string(&path).expect("read example");
    let wasm = compile_ok(&src);
    assert_eq!(&wasm[0..4], b"\0asm");
}

#[test]
fn test_w100b_valid_multi_assign_unchanged() {
    // 合法多元赋值（同类、字面量可适配）不误伤。
    compile_ok(
        "main() {\n var a : Int64\n var b : Int64\n (a, b) = (1, 2)\n return 0\n}",
    );
}
