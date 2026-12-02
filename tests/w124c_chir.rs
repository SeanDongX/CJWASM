//! w124c 回归：Unit 是单值类型，`Unit == Unit` 降低为常量真、`!=` 降低为常量假。
//!
//! 修复前 Unit 变量的读取被降级为「读 + drop」，通用比较对其补零后与另一操作数
//! 的旧值比较，导致 `b: Unit == ()` 等恒 false。修复后在 CHIR 层直接产出常量
//! Block（结果为 Integer(1)/Integer(0)），并保留两侧求值副作用。

use cjwasm::chir::{CHIRBlock, CHIRExpr, CHIRExprKind, CHIRProgram, CHIRStmt};

fn lower(src: &str) -> Result<CHIRProgram, String> {
    let src = src.to_string();
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(move || {
            let mut program = cjwasm::pipeline::parse_source(&src)?;
            cjwasm::optimizer::optimize_program(&mut program);
            cjwasm::monomorph::monomorphize_program(&mut program);
            cjwasm::chir::lower_program(&program)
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

fn visit_expr<'a>(e: &'a CHIRExpr, f: &mut dyn FnMut(&'a CHIRExpr)) {
    f(e);
    match &e.kind {
        CHIRExprKind::Block(b) => visit_block(b, f),
        CHIRExprKind::Unary { expr, .. } | CHIRExprKind::Cast { expr, .. } => visit_expr(expr, f),
        CHIRExprKind::Binary { left, right, .. } => {
            visit_expr(left, f);
            visit_expr(right, f);
        }
        CHIRExprKind::Call { args, .. } => args.iter().for_each(|a| visit_expr(a, f)),
        CHIRExprKind::If {
            cond,
            then_block,
            else_block,
        } => {
            visit_expr(cond, f);
            visit_block(then_block, f);
            if let Some(eb) = else_block {
                visit_block(eb, f);
            }
        }
        _ => {}
    }
}

fn visit_block<'a>(b: &'a CHIRBlock, f: &mut dyn FnMut(&'a CHIRExpr)) {
    for s in &b.stmts {
        match s {
            CHIRStmt::Let { value, .. }
            | CHIRStmt::Assign { value, .. }
            | CHIRStmt::Expr(value)
            | CHIRStmt::Return(Some(value)) => visit_expr(value, f),
            _ => {}
        }
    }
    if let Some(r) = &b.result {
        visit_expr(r, f);
    }
}

/// 收集 main 体中所有「result 为 Integer 常量」的 Block。
fn constant_block_results(p: &CHIRProgram) -> Vec<i64> {
    let mut out = Vec::new();
    let mut collect = |e: &CHIRExpr| {
        if let CHIRExprKind::Block(b) = &e.kind {
            if let Some(r) = &b.result {
                if let CHIRExprKind::Integer(v) = r.kind {
                    out.push(v);
                }
            }
        }
    };
    visit_block(main_body(p), &mut collect);
    out
}

#[test]
fn w124c_unit_eq_lowers_to_true_const() {
    let p = lower(
        "main() {\n\
           let b: Unit = ()\n\
           let r: Bool = b == ()\n\
           println(r)\n\
         }\n",
    )
    .expect("lower 应成功");
    let consts = constant_block_results(&p);
    assert!(
        consts.contains(&1),
        "Unit == 应降低为常量真 Block，实际常量块: {:?}",
        consts
    );
}

#[test]
fn w124c_unit_ne_lowers_to_false_const() {
    let p = lower(
        "main() {\n\
           let b: Unit = ()\n\
           let r: Bool = b != ()\n\
           println(r)\n\
         }\n",
    )
    .expect("lower 应成功");
    let consts = constant_block_results(&p);
    assert!(
        consts.contains(&0),
        "Unit != 应降低为常量假 Block，实际常量块: {:?}",
        consts
    );
}
