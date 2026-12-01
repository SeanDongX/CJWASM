//! w125c 回归：`Option<Class>` 可选链字段（`m?.f` / `m?.f = v` / `m?.f++`）。
//!
//! `Option<Class>` 在 CHIR 中为装箱 `[tag@0][payload ptr@4]`，None 也是非空指针。
//! 修复前可选链字段以「指针非空」判 Some 且直接从箱体偏移读字段，对 Some/None 都
//! 读出垃圾。修复后：判 `Load(offset=0) == 1`，从 `Load(offset=4)` 取载荷指针再
//! 读写字段；写入包在判空 If 内（None 不执行、RHS 不求值）。

use cjwasm::chir::{CHIRBlock, CHIRExpr, CHIRExprKind, CHIRLValue, CHIRProgram, CHIRStmt};

fn lower(src: &str) -> CHIRProgram {
    let src = src.to_string();
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(move || -> Result<CHIRProgram, String> {
            let mut program = cjwasm::pipeline::parse_source(&src)?;
            cjwasm::optimizer::optimize_program(&mut program);
            cjwasm::monomorph::monomorphize_program(&mut program);
            cjwasm::chir::lower_program(&program)
        })
        .expect("spawn")
        .join()
        .expect("join")
        .expect("lower")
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
        CHIRExprKind::FieldGet { object, .. } => visit_expr(object, f),
        CHIRExprKind::Store { ptr, value, .. } => {
            visit_expr(ptr, f);
            visit_expr(value, f);
        }
        CHIRExprKind::Print { arg: Some(a), .. } => visit_expr(a, f),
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
            CHIRStmt::Let { value, .. } | CHIRStmt::Assign { value, .. } | CHIRStmt::Expr(value)
            | CHIRStmt::Return(Some(value)) => visit_expr(value, f),
            _ => {}
        }
    }
    if let Some(r) = &b.result {
        visit_expr(r, f);
    }
}

/// `Load { offset }` 是否出现在表达式树中。
fn has_load_offset(e: &CHIRExpr, offset: u32) -> bool {
    let mut found = false;
    visit_expr(e, &mut |x| {
        if let CHIRExprKind::Load { offset: o, .. } = &x.kind {
            if *o == offset {
                found = true;
            }
        }
    });
    found
}

#[test]
fn optchain_field_read_checks_tag_and_loads_payload() {
    let p = lower(
        "class B { public var v: Int64 = 5 }\n\
         class A { public var b: Option<B> = None }\n\
         main() { let a = A(); a.b = Some(B()); println(a.b?.v ?? -1) }\n",
    );
    let body = main_body(&p);
    let mut saw_tag_eq = false;
    let mut saw_payload_load = false;
    let mut saw_field_get = false;
    visit_block(body, &mut |x| {
        if let CHIRExprKind::Binary {
            op: cjwasm::ast::BinOp::Eq,
            left,
            ..
        } = &x.kind
        {
            if let CHIRExprKind::Load { offset: 0, .. } = &left.kind {
                saw_tag_eq = true;
            }
        }
        if let CHIRExprKind::Load { offset: 4, .. } = &x.kind {
            saw_payload_load = true;
        }
        if matches!(x.kind, CHIRExprKind::FieldGet { .. }) {
            saw_field_get = true;
        }
    });
    assert!(saw_tag_eq, "可选链应按 tag==1 判 Some（Load offset 0）");
    assert!(saw_payload_load, "可选链应从 offset 4 取载荷指针");
    assert!(saw_field_get, "可选链字段应读取载荷实例字段");
}

#[test]
fn optchain_field_assign_guarded_by_tag() {
    let p = lower(
        "class B { public var v: Int64 = 5 }\n\
         class A { public var b: Option<B> = None }\n\
         main() { let a = A(); a.b = Some(B()); a.b?.v = 9 }\n",
    );
    let body = main_body(&p);
    // 找到判空 If，其中 then 块内 Assign{ Field{ object: Load(offset=4) } }。
    let mut guarded_field_assign = false;
    visit_block(body, &mut |x| {
        if let CHIRExprKind::If { cond, then_block, .. } = &x.kind {
            let is_tag_eq = matches!(
                &cond.kind,
                CHIRExprKind::Binary { op: cjwasm::ast::BinOp::Eq, left, .. }
                    if matches!(left.kind, CHIRExprKind::Load { offset: 0, .. })
            );
            if is_tag_eq {
                for s in &then_block.stmts {
                    if let CHIRStmt::Assign {
                        target: CHIRLValue::Field { object, .. },
                        ..
                    } = s
                    {
                        if matches!(object.kind, CHIRExprKind::Load { offset: 4, .. }) {
                            guarded_field_assign = true;
                        }
                    }
                }
            }
        }
    });
    assert!(
        guarded_field_assign,
        "a?.v = x 应在 tag==1 守卫内对载荷指针（Load offset 4）字段赋值"
    );
}
