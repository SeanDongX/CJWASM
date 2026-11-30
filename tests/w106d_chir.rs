//! w106d 回归：
//! - Float16 期望上下文（`let a: Float16 = ...` / Float16 返回）的纯字面量
//!   常量表达式不得在 AST 优化器按 f64 折叠，须保留为运算节点交由 lowering
//!   逐算子按 binary16 舍入（cjc 口径：`0.1 + 0.2` → 0.299805）；
//! - 非 Float16 上下文（Float64）仍执行常量折叠；
//! - struct 普通 static func 体内裸引用 static 字段解析到 `__static_<S>_<f>`
//!   模块级全局槽（w105c 仅覆盖 struct `static init`）。

use cjwasm::ast::BinOp;
use cjwasm::chir::{CHIRBlock, CHIRExpr, CHIRExprKind, CHIRProgram, CHIRStmt};

fn lower_ok(src: &str) -> CHIRProgram {
    // 调试构建默认测试栈仅 2MB，递归 lowering 易溢出；在 32MB 栈上执行
    // （与 w104b/w91b 等 CHIR 测试一致）。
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
fn test_w106d_f16_literal_arith_not_folded() {
    let p = lower_ok("main() {\n  let a: Float16 = 0.1 + 0.2\n  println(a.toString())\n}");
    let mut add_found = false;
    visit_block(main_body(&p), &mut |e| {
        if let CHIRExprKind::Binary { op: BinOp::Add, .. } = &e.kind {
            if e.ty == cjwasm::ast::Type::Float16 {
                add_found = true;
            }
        }
    });
    assert!(
        add_found,
        "Float16 上下文的 0.1 + 0.2 应保留为 Binary Add（逐算子 half 舍入），不得被 AST 优化器按 f64 折叠"
    );
}

#[test]
fn test_w106d_f16_return_arith_not_folded() {
    let p = lower_ok(
        "func h(): Float16 {\n  return 0.1 + 0.2\n}\nmain() {\n  println(h().toString())\n}",
    );
    let f = p
        .functions
        .iter()
        .find(|f| f.name == "h")
        .expect("h 函数");
    let mut add_found = false;
    visit_block(&f.body, &mut |e| {
        if let CHIRExprKind::Binary { op: BinOp::Add, .. } = &e.kind {
            if e.ty == cjwasm::ast::Type::Float16 {
                add_found = true;
            }
        }
    });
    assert!(
        add_found,
        "Float16 返回上下文的 0.1 + 0.2 应保留为 Binary Add，不得被折叠"
    );
}

#[test]
fn test_w106d_f64_literal_arith_still_folded() {
    let p = lower_ok("main() {\n  let a: Float64 = 0.1 + 0.2\n  println(a.toString())\n}");
    let mut add_found = false;
    visit_block(main_body(&p), &mut |e| {
        if let CHIRExprKind::Binary { op: BinOp::Add, .. } = &e.kind {
            if e.ty == cjwasm::ast::Type::Float64 {
                add_found = true;
            }
        }
    });
    assert!(!add_found, "Float64 上下文仍应折叠常量表达式（行为不变）");
}

#[test]
fn test_w106d_struct_static_func_naked_static_field() {
    let p = lower_ok(
        "struct S {\n  static var x: Int64 = 5\n  static func get(): Int64 {\n    return x\n  }\n}\nmain() {\n  println(S.get())\n}",
    );
    let f = p
        .functions
        .iter()
        .find(|f| f.name == "S.get")
        .expect("S.get 函数");
    let mut hit = false;
    visit_block(&f.body, &mut |e| {
        if let CHIRExprKind::Global(name) = &e.kind {
            if name == "__static_S_x" {
                hit = true;
            }
        }
    });
    assert!(
        hit,
        "struct static func 体内裸 static 字段引用应解析到 __static_S_x 全局槽"
    );
}
