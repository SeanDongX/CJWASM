//! w74b 回归：容器键与装箱（D4 / D5 / D7）。
//!
//! - D4：实现 Hashable & Equatable 的 class 作 HashMap 键，走用户
//!   hashCode/op_eq 的 struct 键 helper 路径（对象指针键）。
//! - D5：`Option<Int64>` 作 HashMap 键，走 `__option_hash_i64`/`__option_eq_i64`
//!   helper（Option 盒按 tag+载荷比较）。
//! - D7：`Any` 装箱 Option 后的类型模式，绑定值为 Option 盒引用（TypeTest
//!   Tag(ANY_TAG_OBJECT)），而非退化恒匹配绑定。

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

/// w78b（项 1）：这些用例的递归下降（monomorph/lower/drop）在 debug 模式默认 2MB
/// 线程栈下会溢出。将用例放到 32MB 栈的线程中运行并 join，使默认 `cargo test` 全过。
fn run_with_big_stack<F: FnOnce() + Send + 'static>(f: F) {
    std::thread::Builder::new()
        .stack_size(32 << 20)
        .spawn(f)
        .expect("spawn big-stack test thread")
        .join()
        .expect("big-stack test thread panicked");
}

/// D7：`Any = Option<...>` 后的 `case x: Option<...>` 必须降为
/// `TypeTest{ test: Tag(ANY_TAG_OBJECT=200), binding_wasm_ty: I32 }`，
/// 绑定盒载荷（Option 盒引用）。此前该模式退化为恒匹配 Binding（载荷丢失）。
#[test]
fn test_w74b_any_option_type_pattern_binds_box_ref() {
    run_with_big_stack(|| {
    let src = r#"
main() {
    let a: Any = Option<Option<Int64>>.Some(Option<Int64>.Some(42))
    match (a) {
        case x: Option<Option<Int64>> => println(x.getOrThrow().getOrThrow())
        case _ => println("other")
    }
}
"#;
    let (chir, _wasm) = lower_and_generate(src);
    let dbg = format!("{:?}", chir);
    assert!(
        dbg.contains("TypeTest"),
        "Option 类型模式应降为 TypeTest，实际 CHIR 中未出现 TypeTest"
    );
    assert!(
        dbg.contains(&format!("Tag({})", cjwasm::chir::ANY_TAG_OBJECT)),
        "Option 类型模式应以 Tag(ANY_TAG_OBJECT) 判别（盒 tag 200）"
    );
    });
}

/// D4：实现 Hashable 的 class 作 HashMap 键的完整流水线可编译为合法 WASM
/// （键路径从「裸 i64 指针相等」切换为 struct helper：对象指针 + 用户 op_eq）。
/// 该程序同时覆盖 put/get/contains/size + 重复键更新。
#[test]
fn test_w74b_class_key_compiles() {
    run_with_big_stack(|| {
    let src = r#"
import std.collection.*
class K <: Hashable & Equatable<K> {
    let id: Int64
    let tag: String
    init(id: Int64, tag: String) { this.id = id; this.tag = tag }
    public func hashCode(): Int64 { return id * 31 }
    public operator func ==(o: K): Bool { return id == o.id }
}
main() {
    let m = HashMap<K, Int64>()
    m[K(1, "a")] = 10
    m[K(2, "b")] = 20
    println(m.get(K(1, "other")).getOrThrow())
    println(m.contains(K(3, "?")))
    m[K(1, "z")] = 99
    println(m.get(K(1, "q")).getOrThrow())
    println(m.size)
}
"#;
    let (_chir, wasm) = lower_and_generate(src);
    assert_valid_wasm(&wasm);
    });
}

/// D5：`HashMap<Option<Int64>, Int64>` 的完整流水线（None + Some 键、put/get/
/// contains/size）可编译为合法 WASM；两个 Option 键助手须与既有 struct 键助手
/// 同序发射（RT_NAMES/lower.rs 镜像/RT_PARAM_TYPES 三表一致）。
#[test]
fn test_w74b_option_key_compiles() {
    run_with_big_stack(|| {
    let src = r#"
import std.collection.*
main() {
    let m = HashMap<Option<Int64>, Int64>()
    m[Some(1)] = 10
    m[None] = 20
    m[Some(2)] = 30
    println(m.get(Some(1)).getOrThrow())
    println(m.get(None).getOrThrow())
    println(m.contains(Some(3)))
    println(m.size)
}
"#;
    let (_chir, wasm) = lower_and_generate(src);
    assert_valid_wasm(&wasm);
    });
}
