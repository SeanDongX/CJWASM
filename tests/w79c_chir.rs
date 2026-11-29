//! w79c 回归：杂项单测（D7/D8/D9/T1/T2/n02）。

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

/// 这些用例的递归下降在 debug 模式默认 2MB 栈下会溢出；放到 32MB 栈线程运行。
fn run_with_big_stack<F: FnOnce() + Send + 'static>(f: F) {
    std::thread::Builder::new()
        .stack_size(32 << 20)
        .spawn(f)
        .expect("spawn big-stack test thread")
        .join()
        .expect("big-stack test thread panicked");
}

/// D7：`String.fromUtf8(Array<UInt8>)` 逐字节拷贝（多字节 UTF-8 不丢字节）可编译。
#[test]
fn test_w79c_fromutf8_byte_copy_compiles() {
    run_with_big_stack(|| {
        let src = r#"
main() {
    let bytes: Array<UInt8> = [104, 105, 33]
    println(String.fromUtf8(bytes))
    let uni = "héllo".toArray()
    println(String.fromUtf8(uni))
}
"#;
        let (_chir, wasm) = lower_and_generate(src);
        assert_valid_wasm(&wasm);
    });
}

/// D8：`Any as Int64/Float64` 的 Option 载荷不再被后续分配覆盖，可编译。
#[test]
fn test_w79c_any_as_builtin_numeric_compiles() {
    run_with_big_stack(|| {
        let src = r#"
main() {
    let a: Any = 42
    let o = a as Int64
    println(o.getOrDefault({ => -1 }))
    println(o.getOrThrow())
    let b: Any = 2.5
    let of = b as Float64
    println(of.getOrDefault({ => 0.0 }))
    println((b as Float64).getOrDefault({ => 0.0 }))
}
"#;
        let (_chir, wasm) = lower_and_generate(src);
        assert_valid_wasm(&wasm);
    });
}

/// D9：`Float64.isNaN()/isInf()` 降为浮点比较（isNaN ≙ x != x）。
#[test]
fn test_w79c_float_nan_inf_classify() {
    run_with_big_stack(|| {
        let src = r#"
main() {
    let z = 0.0
    let n = z / z
    let inf = 1.0 / z
    println(n.isNaN())
    println(inf.isInf())
    println((-inf).isInf())
}
"#;
        let (chir, wasm) = lower_and_generate(src);
        assert_valid_wasm(&wasm);
        let dbg = format!("{:?}", chir);
        // isNaN 以 `x != x` 表达，应出现浮点不等比较。
        assert!(dbg.contains("NotEq"), "Float64.isNaN 应降为浮点不等比较");
    });
}

/// T1/T2：泛型接口默认方法 / extend<T> 方法返回捕获 this/receiver 的闭包可编译。
#[test]
fn test_w79c_capture_this_closure_in_synthesized_method() {
    run_with_big_stack(|| {
        let src = r#"
interface Source<T> {
    func get(): T
    func make(): () -> T { return { => get() } }
    func twice(): T {
        let f = make()
        return f()
    }
}

class A <: Source<Int64> {
    let v: Int64
    init(v: Int64) { this.v = v }
    public func get(): Int64 { return v }
}

class Box<T> {
    let v: T
    init(v: T) { this.v = v }
}

extend<T> Box<T> {
    public func getter(): () -> T { return { => v } }
}

main() {
    let a = A(7)
    println(a.twice())
    let b = Box<Int64>(10)
    let g = b.getter()
    println(g())
}
"#;
        let (_chir, wasm) = lower_and_generate(src);
        assert_valid_wasm(&wasm);
    });
}

/// n02：无约束类型形参的成员访问（字段链上的方法调用）应被语义分析拒绝。
#[test]
fn test_w79c_unconstrained_generic_member_rejected() {
    run_with_big_stack(|| {
        let src = r#"
class Box<T> {
    let v: T
    init(v: T) { this.v = v }
}

func f<T>(b: Box<T>) {
    b.v.nonexistentMethod()
}

main() {
    f<Int64>(Box<Int64>(3))
}
"#;
        let err = cjwasm::pipeline::parse_source(src)
            .expect_err("无约束类型形参调用不存在的方法应被拒绝");
        assert!(
            err.contains("无约束类型参数没有成员函数"),
            "错误信息应指出无约束类型参数成员调用，实际: {err}"
        );
    });
}

/// n02 对照：有约束（where T <: I）的类型形参成员调用必须仍被接受。
#[test]
fn test_w79c_constrained_generic_member_accepted() {
    run_with_big_stack(|| {
        let src = r#"
interface I {
    func m(): Int64
}

func f<T>(x: T) where T <: I {
    println(x.m())
}

class C <: I {
    public func m(): Int64 { return 1 }
}

main() {
    f<C>(C())
}
"#;
        let (_chir, wasm) = lower_and_generate(src);
        assert_valid_wasm(&wasm);
    });
}
