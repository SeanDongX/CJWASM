//! w110a 回归：Float32/Float16 字符串插值。
//! WASM 中 Float32/Float16 均以 F32 表示；插值 lowering 此前只处理 I64/F64，
//! F32 落入 `_` 兜底按 I64 截断（`"${0.5f32}"` → "0"）。修复后显式将 F32 提升到
//! F64 再走 `__f64_to_str`（六位小数），与 cjc 输出口径一致。
//!
//! 断言按「形状」：插值内应出现「单实参调用且实参为 F32→F64 Cast」的 __f64_to_str
//! 调用，且不再出现 F32→I64 截断 Cast。

use cjwasm::chir::{CHIRBlock, CHIRExpr, CHIRExprKind, CHIRProgram, CHIRStmt};

fn lower_ok(src: &str) -> CHIRProgram {
    let src = src.to_string();
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(move || {
            let mut program = cjwasm::pipeline::parse_source(&src).expect("parse ok");
            cjwasm::optimizer::optimize_program(&mut program);
            cjwasm::monomorph::monomorphize_program(&mut program);
            cjwasm::chir::lower_program(&program).expect("lower ok")
        })
        .expect("spawn")
        .join()
        .expect("join")
}

fn main_body(p: &CHIRProgram) -> &CHIRBlock {
    &p.functions
        .iter()
        .find(|f| f.name == "main")
        .expect("main 函数")
        .body
}

fn visit_block<'a>(blk: &'a CHIRBlock, f: &mut dyn FnMut(&'a CHIRExpr)) {
    for s in &blk.stmts {
        visit_stmt(s, f);
    }
    if let Some(r) = &blk.result {
        visit_expr(r, f);
    }
}

fn visit_stmt<'a>(s: &'a CHIRStmt, f: &mut dyn FnMut(&'a CHIRExpr)) {
    match s {
        CHIRStmt::Let { value, .. } => visit_expr(value, f),
        CHIRStmt::Assign { value, .. } => visit_expr(value, f),
        CHIRStmt::Expr(e) => visit_expr(e, f),
        CHIRStmt::Return(Some(e)) => visit_expr(e, f),
        CHIRStmt::While { cond, body } => {
            visit_expr(cond, f);
            visit_block(body, f);
        }
        CHIRStmt::Loop { body } => visit_block(body, f),
        CHIRStmt::Return(None) | CHIRStmt::Break | CHIRStmt::Continue => {}
    }
}

fn visit_expr<'a>(e: &'a CHIRExpr, f: &mut dyn FnMut(&'a CHIRExpr)) {
    f(e);
    match &e.kind {
        CHIRExprKind::Binary { left, right, .. } => {
            visit_expr(left, f);
            visit_expr(right, f);
        }
        CHIRExprKind::Unary { expr, .. } => visit_expr(expr, f),
        CHIRExprKind::Cast { expr, .. } => visit_expr(expr, f),
        CHIRExprKind::Call { args, .. } => {
            for a in args {
                visit_expr(a, f);
            }
        }
        CHIRExprKind::MethodCall { receiver, args, .. } => {
            visit_expr(receiver, f);
            for a in args {
                visit_expr(a, f);
            }
        }
        CHIRExprKind::Load { ptr, .. } => visit_expr(ptr, f),
        CHIRExprKind::Store { ptr, value, .. } => {
            visit_expr(ptr, f);
            visit_expr(value, f);
        }
        CHIRExprKind::Match { subject, arms } => {
            visit_expr(subject, f);
            for arm in arms {
                visit_block(&arm.body, f);
            }
        }
        CHIRExprKind::ArrayNew { len, init } => {
            visit_expr(len, f);
            visit_expr(init, f);
        }
        CHIRExprKind::ArrayLiteral { elements } => {
            for e in elements {
                visit_expr(e, f);
            }
        }
        CHIRExprKind::ArrayGet { array, index } => {
            visit_expr(array, f);
            visit_expr(index, f);
        }
        CHIRExprKind::ArraySet { array, index, value } => {
            visit_expr(array, f);
            visit_expr(index, f);
            visit_expr(value, f);
        }
        CHIRExprKind::TupleNew { elements } => {
            for e in elements {
                visit_expr(e, f);
            }
        }
        CHIRExprKind::TupleGet { tuple, .. } => visit_expr(tuple, f),
        CHIRExprKind::StructNew { fields, .. } => {
            for (_, e) in fields {
                visit_expr(e, f);
            }
        }
        CHIRExprKind::FieldGet { object, .. } => visit_expr(object, f),
        CHIRExprKind::FieldSet { object, value, .. } => {
            visit_expr(object, f);
            visit_expr(value, f);
        }
        CHIRExprKind::Print { arg, .. } => {
            if let Some(a) = arg {
                visit_expr(a, f);
            }
        }
        CHIRExprKind::Block(b) => visit_block(b, f),
        CHIRExprKind::If { cond, then_block, else_block } => {
            visit_expr(cond, f);
            visit_block(then_block, f);
            if let Some(e) = else_block {
                visit_block(e, f);
            }
        }
        _ => {}
    }
}

/// 「单实参调用且实参为 F32→F64 Cast」——插值把 F32 提升到 F64 的形状。
fn is_f32_promote_call(e: &CHIRExpr) -> bool {
    if let CHIRExprKind::Call { args, .. } = &e.kind {
        if args.len() == 1 {
            if let CHIRExprKind::Cast { from_ty, to_ty, .. } = &args[0].kind {
                return *from_ty == wasm_encoder::ValType::F32
                    && *to_ty == wasm_encoder::ValType::F64;
            }
        }
    }
    false
}

fn count_cast(p: &CHIRProgram, from: wasm_encoder::ValType, to: wasm_encoder::ValType) -> usize {
    let mut n = 0;
    visit_block(main_body(p), &mut |e| {
        if let CHIRExprKind::Cast { from_ty, to_ty, .. } = &e.kind {
            if *from_ty == from && *to_ty == to {
                n += 1;
            }
        }
    });
    n
}

fn count_f32_promote_calls(p: &CHIRProgram) -> usize {
    let mut n = 0;
    visit_block(main_body(p), &mut |e| {
        if is_f32_promote_call(e) {
            n += 1;
        }
    });
    n
}

#[test]
fn test_w110a_float32_interp_promotes_f64() {
    let src = "main() {\n\
        let x = 0.5f32\n\
        println(\"v=${x}\")\n\
    }";
    let p = lower_ok(src);
    assert!(
        count_f32_promote_calls(&p) >= 1,
        "Float32 插值应含 F32→F64 提升 + __f64_to_str 调用"
    );
    assert_eq!(
        count_cast(&p, wasm_encoder::ValType::F32, wasm_encoder::ValType::I64),
        0,
        "Float32 插值不应再出现 F32→I64 截断（旧缺陷：0.5f32 打印成 0）"
    );
}

#[test]
fn test_w110a_float16_interp_promotes_f64() {
    let src = "main() {\n\
        let x = 0.5f16\n\
        println(\"v=${x}\")\n\
    }";
    let p = lower_ok(src);
    assert!(
        count_f32_promote_calls(&p) >= 1,
        "Float16 插值应含 F32→F64 提升 + __f64_to_str 调用"
    );
    assert_eq!(
        count_cast(&p, wasm_encoder::ValType::F32, wasm_encoder::ValType::I64),
        0,
        "Float16 插值不应再出现 F32→I64 截断"
    );
}

#[test]
fn test_w110a_float64_interp_direct() {
    let src = "main() {\n\
        let x = 0.5f64\n\
        println(\"v=${x}\")\n\
    }";
    let p = lower_ok(src);
    // Float64 直接走 __f64_to_str，无需 F32 提升。
    assert_eq!(
        count_f32_promote_calls(&p),
        0,
        "Float64 插值不应含 F32→F64 提升"
    );
}
