//! w76b 回归：泛型接口默认方法（D4）、泛型 struct 字段闭包（D2）、
//! Any 经泛型容器与 as/getOrThrow（D6）。
//!
//! - D4：`interface I<T> { func twice(x:T):T { return f(f(x)) } }` 经实现类
//!   调用须按实现类型特化默认体（合成 `Inc.twice`），而非静默返回 unit。
//! - D2：`struct Holder<T> { let fn: (T)->T }` 的 λ 实参须按字段函数类型
//!   注入形参/返回类型（`__lambda_*` 签名为 (env, T)->T），否则 call_indirect
//!   签名失配 trap（String/Bool 实例化）。
//! - D6：`a: Any` 的 `(a as Int64)` 须推断为 Option<Int64>（getOrThrow 才能
//!   按 i64 载荷解包）；`Box<Any>(42)` 的构造实参须装箱。

use cjwasm::ast::{Program, Type};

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

/// D4：泛型接口默认方法按实现类型特化为 `Owner.method`，返回类型代入 T。
#[test]
fn test_w76b_generic_iface_default_methods_specialized() {
    run_with_big_stack(|| {
    let src = r#"
interface I<T> {
    func f(x: T): T
    func twice(x: T): T { return f(f(x)) }
    func thrice(x: T): T { return f(twice(x)) }
}
class Inc <: I<Int64> {
    public func f(x: Int64): Int64 { return x + 1 }
}
class WrapS <: I<String> {
    public func f(x: String): String { return "[" + x + "]" }
}
main() {
    let i = Inc()
    println(i.twice(5))
    println(i.thrice(5))
    let w = WrapS()
    println(w.twice("a"))
    println(w.thrice("a"))
}
"#;
    let (chir, wasm) = lower_and_generate(src);
    assert_valid_wasm(&wasm);
    let find = |name: &str| {
        chir.functions
            .iter()
            .find(|f| f.name == name)
            .unwrap_or_else(|| panic!("缺少特化默认方法 {name}"))
    };
    assert_eq!(find("Inc.twice").return_ty, Type::Int64);
    assert_eq!(find("Inc.thrice").return_ty, Type::Int64);
    assert_eq!(find("WrapS.twice").return_ty, Type::String);
    assert_eq!(find("WrapS.thrice").return_ty, Type::String);
    // 实现类的泛型实参须代入默认方法形参（x: T → Int64 / String）。
    let inc_twice = find("Inc.twice");
    assert_eq!(inc_twice.params.last().map(|p| p.ty.clone()), Some(Type::Int64));
    let wrap_twice = find("WrapS.twice");
    assert_eq!(wrap_twice.params.last().map(|p| p.ty.clone()), Some(Type::String));
    });
}

/// D2：泛型 struct 字段闭包的 λ 合成签名按字段函数类型（T 已代入）生成。
#[test]
fn test_w76b_generic_struct_closure_field_lambda_signature() {
    run_with_big_stack(|| {
    let src = r#"
struct Holder<T> {
    let fn: (T) -> T
    let val: T
    init(fn: (T) -> T, val: T) { this.fn = fn; this.val = val }
    func run(): T { return fn(val) }
}
main() {
    let h = Holder<Int64>({ x => x + 100 }, 5)
    println(h.run())
    let hs = Holder<String>({ s => s + s }, "ab")
    println(hs.run())
    let hb = Holder<Bool>({ b => !b }, true)
    println(hb.run())
}
"#;
    let (chir, wasm) = lower_and_generate(src);
    assert_valid_wasm(&wasm);
    let lambdas: Vec<_> = chir
        .functions
        .iter()
        .filter(|f| f.name.starts_with("__lambda_"))
        .collect();
    // 三个 λ 的形参/返回须分别为 Int64/String/Bool（而非全部默认 Int64）。
    let has_sig = |t: &Type| {
        lambdas.iter().any(|f| {
            f.params.len() == 2 && &f.params[1].ty == t && &f.return_ty == t
        })
    };
    assert!(has_sig(&Type::Int64), "缺少 (Int64)->Int64 的 λ 合成: {:?}",
        lambdas.iter().map(|f| (&f.name, &f.return_ty)).collect::<Vec<_>>());
    assert!(has_sig(&Type::String), "缺少 (String)->String 的 λ 合成");
    assert!(has_sig(&Type::Bool), "缺少 (Bool)->Bool 的 λ 合成");
    });
}

/// D6：`Any as 内建类型` 推断为 Option<T>；`Box<Any>` 构造可编译为合法 wasm。
#[test]
fn test_w76b_any_cast_infers_option_and_boxing_compiles() {
    run_with_big_stack(|| {
    let src = r#"
class Box<T> {
    let v: T
    init(v: T) { this.v = v }
    func get(): T { return v }
}
main() {
    let b = Box<Any>(42)
    let x: Any = b.get()
    println((x as Int64) ?? -1)
    let d: Any = 42
    println((d as Int64).getOrThrow().toString())
}
"#;
    // 推断：`(d as Int64)` 结果为 Option<Int64>（而非保守 Int32）。
    let program = monomorphize(src);
    let mut ctx = cjwasm::chir::type_inference::TypeInferenceContext::from_program(&program);
    ctx.add_local("d".to_string(), Type::Struct("Any".to_string(), vec![]));
    let cast = cjwasm::ast::Expr::Cast {
        expr: Box::new(cjwasm::ast::Expr::Var("d".to_string())),
        target_ty: Type::Int64,
    };
    let inferred = ctx.infer_expr(&cast).expect("infer ok");
    assert_eq!(
        inferred,
        Type::Option(Box::new(Type::Int64)),
        "Any as Int64 应推断为 Option<Int64>"
    );
    // 完整流水线可编译为合法 wasm。
    let (_chir, wasm) = lower_and_generate(src);
    assert_valid_wasm(&wasm);
    });
}
