//! w104b 回归：Float16 二元算术结果半精度舍回 + 比较算子类型化 + toString 分派。
//!
//! 覆盖：
//! - Float16 的 `+ - * /` 结果经 `__f16_round`（Call）包装，使每算子后回到
//!   binary16 可表示精度（cjc 口径）；
//! - Float32 算术不产生该包装（不误伤既有 f32 路径）；
//! - Float16 比较（`<` 等）的 CHIR Binary 操作数为 f32、结果为 i32（此前
//!   wasm 后端缺 f32 比较指令，生成非法 wasm）；
//! - `Float16.toString()` 分派到 `__f64_to_str`（提升 f32→f64），返回 String。

use cjwasm::ast::{BinOp, Type};
use cjwasm::chir::{CHIRBlock, CHIRExpr, CHIRExprKind, CHIRProgram, CHIRStmt};
use wasm_encoder::ValType;

fn lower_ok(src: &str) -> CHIRProgram {
    // 调试构建默认测试栈仅 2MB，递归 lowering 易溢出；在 32MB 栈上执行
    // （与 w91b/w96a 等 CHIR 测试一致）。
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
        CHIRExprKind::Unary { expr, .. } | CHIRExprKind::Cast { expr, .. } => visit_expr(expr, f),
        CHIRExprKind::Load { ptr, .. } => visit_expr(ptr, f),
        CHIRExprKind::Store { ptr, value, .. } => {
            visit_expr(ptr, f);
            visit_expr(value, f);
        }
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
        CHIRExprKind::If { cond, then_block, else_block } => {
            visit_expr(cond, f);
            visit_block(then_block, f);
            if let Some(b) = else_block {
                visit_block(b, f);
            }
        }
        CHIRExprKind::Block(b) => visit_block(b, f),
        CHIRExprKind::Print { arg, .. } => {
            if let Some(a) = arg {
                visit_expr(a, f);
            }
        }
        _ => {}
    }
}

#[test]
fn test_w104b_f16_arith_rounds_to_half() {
    let p = lower_ok("main() {\n  let a: Float16 = 1.5f16\n  println((a + a).toString())\n}");
    let mut wrapped = false;
    visit_block(main_body(&p), &mut |e| {
        if let CHIRExprKind::Call { args, .. } = &e.kind {
            if e.ty == Type::Float16 && args.len() == 1 {
                if let CHIRExprKind::Binary { op: BinOp::Add, .. } = &args[0].kind {
                    wrapped = true;
                }
            }
        }
    });
    assert!(
        wrapped,
        "Float16 加法结果应经 __f16_round 包装（Call(ty=Float16, args=[Binary Add])）"
    );
}

#[test]
fn test_w104b_f32_arith_not_wrapped() {
    let p = lower_ok("main() {\n  let a: Float32 = 1.5f32\n  println(a + a)\n}");
    let mut wrapped = false;
    visit_block(main_body(&p), &mut |e| {
        if let CHIRExprKind::Call { args, .. } = &e.kind {
            if e.ty == Type::Float32 && args.len() == 1 {
                if matches!(args[0].kind, CHIRExprKind::Binary { op: BinOp::Add, .. }) {
                    wrapped = true;
                }
            }
        }
    });
    assert!(!wrapped, "Float32 算术不应经 Float16 舍回包装");
}

#[test]
fn test_w104b_f16_comparison_is_f32_i32() {
    let p = lower_ok("main() {\n  let h: Float16 = 1.25\n  println(h < 2.0f16)\n}");
    let mut found = false;
    visit_block(main_body(&p), &mut |e| {
        if let CHIRExprKind::Binary { op: BinOp::Lt, left, right } = &e.kind {
            if e.wasm_ty == ValType::I32
                && left.wasm_ty == ValType::F32
                && right.wasm_ty == ValType::F32
            {
                found = true;
            }
        }
    });
    assert!(
        found,
        "Float16 比较应降为 f32 操作数、i32 结果的 Binary(Lt)"
    );
}

#[test]
fn test_w104b_f16_tostring_goes_f64() {
    let p = lower_ok("main() {\n  let a: Float16 = 0.1f16\n  println(a.toString())\n}");
    let mut cast_found = false;
    visit_block(main_body(&p), &mut |e| {
        if e.ty == Type::String {
            if let CHIRExprKind::Call { args, .. } = &e.kind {
                if let Some(a0) = args.first() {
                    if let CHIRExprKind::Cast { from_ty: ValType::F32, to_ty: ValType::F64, .. } =
                        &a0.kind
                    {
                        cast_found = true;
                    }
                }
            }
        }
    });
    assert!(
        cast_found,
        "Float16.toString() 应先提升 f32→f64 再调用 __f64_to_str"
    );
}
