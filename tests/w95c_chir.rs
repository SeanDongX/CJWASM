//! w95c 回归：绑定捕获族残差（NF17 Or 模式臂内的 λ / NF18 while-let 绑定捕获）。
//!
//! 覆盖：
//! - NF17：Or 模式臂体只降低一次（各展开臂共享同一体）——此前每子模式各降一次，
//!   而成名 λ 预收集只遍历一次，第二个展开臂的 `__lambda_N` 未注册（func_idx 回落 0）
//!   → call_indirect 类型失配 trap。
//! - NF18：while-let 体内 λ 必须被预收集（`collect_lambdas_from_stmt` 此前缺
//!   WhileLet 分支）→ 否则 func_idx 回落 0 trap。
//! - NF18：while-let 载荷读取对齐须与载荷宽度一致（此前恒 align=3，载荷为 32 位
//!   枚举/对象指针时生成非法 wasm）。

use cjwasm::chir::{
    lower_program, CHIRBlock, CHIRExpr, CHIRExprKind, CHIRStmt,
};
use wasm_encoder::ValType;

fn lower_ok(src: &str) -> cjwasm::chir::CHIRProgram {
    let mut program = cjwasm::pipeline::parse_source(src).expect("parse ok");
    cjwasm::optimizer::optimize_program(&mut program);
    cjwasm::monomorph::monomorphize_program(&mut program);
    lower_program(&program).expect("lower ok")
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
        CHIRExprKind::Match { subject, arms } => {
            visit_expr(subject, f);
            for a in arms {
                if let Some(g) = &a.guard {
                    visit_expr(g, f);
                }
                visit_block(&a.body, f);
            }
        }
        CHIRExprKind::Block(b) => visit_block(b, f),
        CHIRExprKind::FieldGet { object, .. }
        | CHIRExprKind::TupleGet { tuple: object, .. }
        | CHIRExprKind::ArrayGet { array: object, .. } => visit_expr(object, f),
        CHIRExprKind::TupleNew { elements } | CHIRExprKind::ArrayLiteral { elements } => {
            for el in elements {
                visit_expr(el, f);
            }
        }
        _ => {}
    }
}

fn main_body(p: &cjwasm::chir::CHIRProgram) -> &CHIRBlock {
    &p.functions
        .iter()
        .find(|f| f.name == "main")
        .expect("main 函数")
        .body
}

#[test]
fn test_w95c_or_arm_body_lowered_once() {
    // Or 模式臂内含 λ：两个展开臂必须共享同一体（旧实现各降一次，第二个 λ
    // 未注册导致运行期 call_indirect 失配）。
    let src = "enum E {\n  | A\n  | B\n}\n\
               main() {\n  let e = E.A\n  match (e) {\n    case A | B =>\n\
               \x20     let f = { => 1 }\n      println(f())\n  }\n}";
    let p = lower_ok(src);
    // 预收集恰好登记一个合成 λ。
    let lambda_count = p
        .functions
        .iter()
        .filter(|f| f.name.starts_with("__lambda_"))
        .count();
    assert_eq!(lambda_count, 1, "Or 臂内的 λ 只应生成一个合成函数");
    // 找到该 match 表达式，断言两个展开臂的体结构一致（证明体只降一次后克隆）。
    let mut arms_dbg: Vec<String> = Vec::new();
    visit_block(main_body(&p), &mut |e| {
        if let CHIRExprKind::Match { arms, .. } = &e.kind {
            if arms.len() == 2 {
                arms_dbg = arms
                    .iter()
                    .map(|a| format!("{:?}", a.body))
                    .collect();
            }
        }
    });
    assert_eq!(arms_dbg.len(), 2, "Or 模式应展开为 2 个臂");
    assert_eq!(
        arms_dbg[0], arms_dbg[1],
        "Or 展开臂的体应完全一致（体只降低一次并克隆）"
    );
}

#[test]
fn test_w95c_whilelet_body_lambda_collected() {
    // while-let 体内 λ 必须被预收集并生成合成函数（旧实现 collect_lambdas_from_stmt
    // 缺 WhileLet 分支 → 不生成 __lambda_，调用点 func_idx=0）。
    let src = "main() {\n  var n = 2\n  var s = 0\n\
               while (let Some(v) <- Some<Int64>(n)) {\n\
               \x20   let f = { => v }\n    s = s + f()\n    n = n - 1\n\
               \x20   if (n <= 0) {\n      break\n    }\n  }\n  println(s)\n}";
    let p = lower_ok(src);
    assert!(
        p.functions.iter().any(|f| f.name.starts_with("__lambda_")),
        "while-let 体内的 λ 应被预收集并生成合成函数"
    );
}

#[test]
fn test_w95c_whilelet_payload_alignment_i32() {
    // 载荷为 32 位枚举指针：偏移 4 的载荷读取必须 align<=2（旧实现恒 align=3 → 非法 wasm）。
    let src = "enum E {\n  | A\n  | B\n  | C(Int64)\n}\n\
               main() {\n  var m = 2\n\
               while (let Some(e) <- Some<E>(E.C(m))) {\n\
               \x20   match (e) {\n      case C(x) => println(x)\n      case _ => println(0)\n    }\n\
               \x20   m = m - 1\n    if (m <= 0) {\n      break\n    }\n  }\n}";
    let p = lower_ok(src);
    let mut checked = 0usize;
    visit_block(main_body(&p), &mut |e| {
        if let CHIRExprKind::Load { offset, align, .. } = &e.kind {
            if *offset == 4 && e.wasm_ty == ValType::I32 {
                checked += 1;
                assert!(*align <= 2, "i32 载荷读取对齐不得超过自然对齐 2（实际 {align}）");
            }
        }
    });
    assert!(checked > 0, "应至少找到一处 while-let 载荷 i32 读取");
}

#[test]
fn test_w95c_whilelet_payload_alignment_i64() {
    // 载荷为 Int64：偏移 4 的读取保持 8 字节对齐（align=3）。
    let src = "main() {\n  var n = 2\n  var s = 0\n\
               while (let Some(v) <- Some<Int64>(n)) {\n\
               \x20   s = s + v\n    n = n - 1\n    if (n <= 0) {\n      break\n    }\n  }\n  println(s)\n}";
    let p = lower_ok(src);
    let mut found = false;
    visit_block(main_body(&p), &mut |e| {
        if let CHIRExprKind::Load { offset, align, .. } = &e.kind {
            if *offset == 4 && e.wasm_ty == ValType::I64 {
                found = true;
                assert_eq!(*align, 3, "i64 载荷读取应对齐 8 字节（align=3）");
            }
        }
    });
    assert!(found, "应至少找到一处 while-let 载荷 i64 读取");
}
