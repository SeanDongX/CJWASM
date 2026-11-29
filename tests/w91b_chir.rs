//! w91b 回归：枚举/Option 载荷族三项（w89a/w89b 机制的边界缺口）。
//!
//! 覆盖：
//! - NF1：`Option<函数类型>` 可空指针表示（None = 0）在 isSome/isNone、分支
//!   返回 None、`f?(...) ??` 空指针守卫下的正确降级与编译。
//! - NF3：`(enum,enum)` 元组模式两分量均为多载荷变体时，逐分量载荷绑定
//!   （VariantPayload 携带 payload_elem 下标）。
//! - NF2：泛型枚举实现接口（模板未特化时）接口类型上的方法调用可解析实现。

use cjwasm::chir::{CHIRBlock, CHIRExpr, CHIRExprKind, CHIRStmt, CHIRTuplePatElem, CHIRPattern};

/// 在更大栈上执行 lowering（调试构建默认测试栈仅 2MB，递归 lowering 易溢出）。
fn with_big_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(f)
        .expect("spawn")
        .join()
        .expect("join")
}

fn lower_ok(src: &str) -> cjwasm::chir::CHIRProgram {
    let src = src.to_string();
    with_big_stack(move || {
        let mut program = cjwasm::pipeline::parse_source(&src).expect("parse ok");
        cjwasm::optimizer::optimize_program(&mut program);
        cjwasm::monomorph::monomorphize_program(&mut program);
        cjwasm::chir::lower_program(&program).expect("lower ok")
    })
}

fn wasm_ok(src: &str) {
    let src = src.to_string();
    with_big_stack(move || {
        let wasm = cjwasm::pipeline::compile_source_to_wasm(&src).expect("compile ok");
        assert_eq!(&wasm[0..4], b"\0asm", "wasm 魔数");
    });
}

// ── 遍历 Match 元组模式，收集 VariantPayload 的 payload_elem ──
fn collect_payload_elems(p: &CHIRPattern, out: &mut Vec<Option<usize>>) {
    match p {
        CHIRPattern::Tuple { elements } => {
            for e in elements {
                if let CHIRTuplePatElem::VariantPayload { payload_elem, .. } = e {
                    out.push(*payload_elem);
                }
            }
        }
        _ => {}
    }
}

fn block_elems(b: &CHIRBlock, out: &mut Vec<Option<usize>>) {
    for s in &b.stmts {
        stmt_elems(s, out);
    }
    if let Some(e) = b.result.as_deref() {
        expr_elems(e, out);
    }
}

fn stmt_elems(s: &CHIRStmt, out: &mut Vec<Option<usize>>) {
    match s {
        CHIRStmt::Let { value, .. } | CHIRStmt::Expr(value) => expr_elems(value, out),
        CHIRStmt::Return(Some(value)) => expr_elems(value, out),
        CHIRStmt::Assign { value, .. } => expr_elems(value, out),
        CHIRStmt::While { cond, body } => {
            expr_elems(cond, out);
            block_elems(body, out);
        }
        CHIRStmt::Loop { body } => block_elems(body, out),
        _ => {}
    }
}

fn expr_elems(e: &CHIRExpr, out: &mut Vec<Option<usize>>) {
    match &e.kind {
        CHIRExprKind::Match { arms, .. } => {
            for a in arms {
                collect_payload_elems(&a.pattern, out);
                block_elems(&a.body, out);
            }
        }
        CHIRExprKind::Block(b) => block_elems(b, out),
        CHIRExprKind::If { cond, then_block, else_block } => {
            expr_elems(cond, out);
            block_elems(then_block, out);
            if let Some(b) = else_block.as_ref() {
                block_elems(b, out);
            }
        }
        _ => {}
    }
}

#[test]
fn test_w91b_option_fn_some_none_predicates_compile() {
    // NF1：Some(f)/None 采用可空闭包指针表示；isSome/isNone 按指针判空。
    wasm_ok(
        "func add1(x: Int64): Int64 { x + 1 }\n\
         main() {\n let a: ?(Int64) -> Int64 = Some(add1)\n let b: ?(Int64) -> Int64 = None\n \
         println(a.isSome()); println(a.isNone()); println(b.isSome()); println(b.isNone()) }",
    );
}

#[test]
fn test_w91b_option_fn_empty_call_guard_compiles() {
    // NF1：`f?(10) ?? -1`（None）须空指针守卫后取右侧，不得把 0 当表槽 call_indirect。
    wasm_ok(
        "main() {\n let f: ?(Int64) -> Int64 = None\n println(f?(10) ?? -1) }",
    );
    // 分支返回 None 的 Option<函数> 值同样为零指针。
    wasm_ok(
        "func add1(x: Int64): Int64 { x + 1 }\n\
         func pick(flag: Bool): ?(Int64) -> Int64 { if (flag) { add1 } else { None } }\n\
         main() { println(pick(true)?(5) ?? -1); println(pick(false)?(5) ?? -1) }",
    );
}

#[test]
fn test_w91b_tuple_enum_double_payload_binds_components() {
    // NF3：B(x1,y1) 的载荷为元组指针，两分量应各自生成 VariantPayload，
    // 且 payload_elem 分别为 0/1（此前 payload 为 Tuple 时完全跳过绑定）。
    let p = lower_ok(
        "enum Key {\n | A(Int64)\n | B(Int64, Int64)\n}\n\
         func eqB(a: Key, b: Key): Bool {\n match ((a, b)) {\n \
         case (B(x1, y1), B(x2, y2)) => x1 == x2 && y1 == y2\n case _ => false\n } }\n\
         main() { println(eqB(B(2, 3), B(2, 3))) }",
    );
    let f = p.functions.iter().find(|f| f.name == "eqB").expect("eqB 函数");
    let mut elems = Vec::new();
    block_elems(&f.body, &mut elems);
    assert!(
        elems.contains(&Some(0)) && elems.contains(&Some(1)),
        "双载荷变体应逐分量绑定（payload_elem 0 与 1），实际={:?}",
        elems
    );
    wasm_ok(
        "enum Key {\n | A(Int64)\n | B(Int64, Int64)\n}\n\
         func eqB(a: Key, b: Key): Bool {\n match ((a, b)) {\n \
         case (B(x1, y1), B(x2, y2)) => x1 == x2 && y1 == y2\n case _ => false\n } }\n\
         main() { println(eqB(B(2, 3), B(2, 3))) }",
    );
}

#[test]
fn test_w91b_generic_enum_implements_interface_compiles() {
    // NF2：泛型枚举实现接口，接口类型变量上调用方法应解析到模板实现（非空串）。
    wasm_ok(
        "interface Describe { func describe(): String }\n\
         enum Wrap<T> <: Describe {\n | Empty\n | Full(T)\n \
         public func describe(): String { match (this) { case Empty => \"empty\"\n case Full(_) => \"full\" } } }\n\
         main() { let d: Describe = Wrap<Int64>.Empty; println(d.describe()) }",
    );
}
