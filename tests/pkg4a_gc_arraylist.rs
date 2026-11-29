//! 任务包 #4 阶段 2.1a 回归：`ArrayList<T_ref>` 的 GC 类型与运行时助手。
//!
//! 本阶段**不接入 lowering**（2.1b 才改 lower_expr 分派），只验证：
//! 1. `GcTypeMap` 对 `ArrayList<String>` / `ArrayList<Any>` 登记
//!    `$RefArr = (array (mut anyref))` 与 `$GArrayList$T`；
//! 2. codegen 在 `--gc` 类型段/函数段发射这些类型与 9 个
//!    `__gc_arraylist_*$T` 助手；
//! 3. 生成的模块通过 wasm 校验（若 PATH 有 `wasmtime` 则 `wasmtime compile`，
//!    否则仅做 magic/version 结构校验，保持 CI 可移植）。
//!
//! 安全网（`string_must_fallback` 等）在 2.1a 仍把 ArrayList<String> 逼回线性，
//! 故这里用 `GcTypeMap::build_with(.., true, true, true)` 强制 GC String/Any，
//! 单独验证「类型+助手」基础设施；接入 lowering 后（2.1b）改走完整 `--gc` 路径。

use std::collections::HashMap;
use std::process::Command;

use cjwasm::ast::Type;
use cjwasm::chir::CHIRBlock;

fn build_map(src: &str) -> cjwasm::chir::GcTypeMap {
    let program = cjwasm::pipeline::parse_source(src).expect("parse ok");
    cjwasm::chir::GcTypeMap::build_with(&program, true, true, true)
}

fn al_ty(elem: Type) -> Type {
    Type::Struct("ArrayList".into(), vec![elem])
}

fn generate_module(map: cjwasm::chir::GcTypeMap) -> Vec<u8> {
    use cjwasm::chir::{CHIRFunction, CHIRProgram};
    let main = CHIRFunction {
        name: "main".into(),
        params: vec![],
        return_ty: Type::Unit,
        return_wasm_ty: wasm_encoder::ValType::I32,
        locals: vec![],
        body: CHIRBlock { stmts: vec![], result: None },
        local_wasm_types: HashMap::new(),
    };
    let prog = CHIRProgram {
        functions: vec![main],
        structs: vec![],
        classes: vec![],
        enums: vec![],
        globals: vec![],
        gc: true,
        gc_types: map,
    };
    let mut gen = cjwasm::codegen::chir_codegen::CHIRCodeGen::new();
    gen.generate(&prog)
}

fn assert_wasm_structure(wasm: &[u8]) {
    assert!(wasm.len() >= 8, "wasm too short: {} bytes", wasm.len());
    assert_eq!(&wasm[0..4], b"\0asm", "bad wasm magic");
    assert_eq!(&wasm[4..8], [1, 0, 0, 0], "bad wasm version");
}

/// 若 PATH 中有 wasmtime，则 `wasmtime compile` 做真实 validate（GC 类型/助手
/// 的合法性）。不存在时跳过（不 fail）。
fn validate_with_wasmtime(wasm: &[u8]) {
    let which = Command::new("wasmtime").arg("--version").output();
    if which.map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("[pkg4a] PATH 无 wasmtime，跳过 validate（不 fail）");
        return;
    }
    let dir = std::env::temp_dir();
    let wasm_path = dir.join(format!("pkg4a_{}.wasm", std::process::id()));
    let out_path = dir.join(format!("pkg4a_{}.cwasm", std::process::id()));
    std::fs::write(&wasm_path, wasm).expect("write temp wasm");
    let output = Command::new("wasmtime")
        .arg("compile")
        .arg("-o")
        .arg(&out_path)
        .arg(&wasm_path)
        .output()
        .expect("spawn wasmtime compile");
    let _ = std::fs::remove_file(&wasm_path);
    let _ = std::fs::remove_file(&out_path);
    assert!(
        output.status.success(),
        "wasmtime compile 失败: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

const SRC: &str = r#"
func take(a: ArrayList<String>, b: ArrayList<Any>): Unit {}
main(): Int64 { return 0 }
"#;

#[test]
fn pkg4a_emits_arraylist_types_and_helpers() {
    let map = build_map(SRC);
    // 类型映射：两个元素族的 $GArrayList$T + 共享 $RefArr。
    assert!(map.gc_arraylist_type_index(&al_ty(Type::String)).is_some());
    assert!(map
        .gc_arraylist_type_index(&al_ty(Type::Struct("Any".into(), vec![])))
        .is_some());
    assert!(map.gc_arraylist_ref_array_index().is_some());
    // 每个元素族 9 个助手。
    let names = map.gc_arraylist_rt_names();
    assert_eq!(names.len(), 18);
    for op in cjwasm::chir::GC_ARRAYLIST_RT_OPS {
        assert!(names.iter().any(|n| n == &format!("__gc_arraylist_{}$String", op)), "missing String {op}");
        assert!(names.iter().any(|n| n == &format!("__gc_arraylist_{}$Any", op)), "missing Any {op}");
    }
    let wasm = generate_module(map);
    assert_wasm_structure(&wasm);
    validate_with_wasmtime(&wasm);
}

#[test]
fn pkg4a_string_only_emits_nine_helpers() {
    let src = r#"func take(a: ArrayList<String>): Unit {}
main(): Int64 { return 0 }"#;
    let map = build_map(src);
    assert_eq!(map.gc_arraylist_rt_names().len(), 9, "single elem family → 9 helpers");
    let wasm = generate_module(map);
    assert_wasm_structure(&wasm);
    validate_with_wasmtime(&wasm);
}
