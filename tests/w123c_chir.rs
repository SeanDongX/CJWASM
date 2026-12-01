//! w123c 回归：String 深水 API 与切片步长 1 的降低形状。
//!
//! - `a[b..e:1]` 是合法切片（cjc：步长必须为 1），此前 parser 把任何带步长的
//!   Range 切片都降为 `Index(Range)`，CHIR 发射 `Unreachable`（运行期 trap）；
//!   修复后常量步长 1 走 `SliceExpr`，不再含 `Unreachable`。
//! - 常量步长 != 1 仍保留 `Index(Range)` → `Unreachable`（对齐 cjc 运行期异常）。
//! - `String.split(..., removeEmpty: f)` / `String.join(a, delimiter: s)` /
//!   `padStart(n)` 缺省空格 padding 均能降低；位置形式 padding、命名 maxSplits、
//!   位置形式 join delimiter 编译期拒收。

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
        _ => {}
    }
}

fn visit_expr<'a>(e: &'a CHIRExpr, f: &mut dyn FnMut(&'a CHIRExpr)) {
    f(e);
    match &e.kind {
        CHIRExprKind::Block(b) => visit_block(b, f),
        CHIRExprKind::If { cond, then_block, else_block } => {
            visit_expr(cond, f);
            visit_block(then_block, f);
            if let Some(b) = else_block {
                visit_block(b, f);
            }
        }
        CHIRExprKind::Binary { left, right, .. } => {
            visit_expr(left, f);
            visit_expr(right, f);
        }
        CHIRExprKind::Unary { expr, .. } => visit_expr(expr, f),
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
        CHIRExprKind::Cast { expr, .. } => visit_expr(expr, f),
        CHIRExprKind::Store { ptr, value, .. } => {
            visit_expr(ptr, f);
            visit_expr(value, f);
        }
        CHIRExprKind::Load { ptr, .. } => visit_expr(ptr, f),
        CHIRExprKind::Print { arg, .. } => {
            if let Some(a) = arg {
                visit_expr(a, f);
            }
        }
        CHIRExprKind::ArrayNew { len, init } => {
            visit_expr(len, f);
            visit_expr(init, f);
        }
        CHIRExprKind::ArrayLiteral { elements } => {
            for a in elements {
                visit_expr(a, f);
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
            for a in elements {
                visit_expr(a, f);
            }
        }
        CHIRExprKind::TupleGet { tuple, .. } => visit_expr(tuple, f),
        CHIRExprKind::StructNew { fields, .. } => {
            for (_, a) in fields {
                visit_expr(a, f);
            }
        }
        CHIRExprKind::FieldGet { object, .. } => visit_expr(object, f),
        CHIRExprKind::FieldSet { object, value, .. } => {
            visit_expr(object, f);
            visit_expr(value, f);
        }
        CHIRExprKind::MathUnary { arg, .. } => visit_expr(arg, f),
        CHIRExprKind::MathBinary { left, right, .. } => {
            visit_expr(left, f);
            visit_expr(right, f);
        }
        CHIRExprKind::BuiltinAbs { val, .. } => visit_expr(val, f),
        CHIRExprKind::BuiltinCompareTo { left, right } => {
            visit_expr(left, f);
            visit_expr(right, f);
        }
        CHIRExprKind::BuiltinStringIsEmpty { val } => visit_expr(val, f),
        CHIRExprKind::CallIndirect { args, callee, .. } => {
            visit_expr(callee, f);
            for a in args {
                visit_expr(a, f);
            }
        }
        _ => {}
    }
}

fn has_unreachable(p: &CHIRProgram) -> bool {
    let mut found = false;
    visit_block(main_body(p), &mut |e| {
        if matches!(e.kind, CHIRExprKind::Unreachable) {
            found = true;
        }
    });
    found
}

#[test]
fn test_w123c_step_one_slice_not_trapped() {
    let p = lower(r#"main() { let a = [1, 2, 3, 4]; println(a[1..3:1][0]) }"#)
        .expect("lower ok");
    assert!(!has_unreachable(&p), "步长 1 的切片不应降为 Unreachable");
}

#[test]
fn test_w123c_step_two_slice_traps() {
    let p = lower(r#"main() { let a = [1, 2, 3, 4]; println(a[0..3:2].size) }"#)
        .expect("lower ok");
    assert!(has_unreachable(&p), "步长 != 1 的切片应按 cjc 运行期异常 trap");
}

#[test]
fn test_w123c_split_remove_empty_lowers() {
    lower(r#"main() { let a = "a,,b".split(",", removeEmpty: true); println(a.size) }"#)
        .expect("removeEmpty 命名实参应可降低");
    lower(r#"main() { let a = "a,,b".split(",", 2, removeEmpty: true); println(a.size) }"#)
        .expect("maxSplits + removeEmpty 应可降低");
}

#[test]
fn test_w123c_join_named_delimiter_lowers() {
    lower(r#"main() { let a = ["x", "y"]; println(String.join(a, delimiter: "-")) }"#)
        .expect("join 命名 delimiter 应可降低");
    lower(r#"main() { let a = ["x", "y"]; println(String.join(a)) }"#)
        .expect("join 缺省 delimiter 应可降低");
}

#[test]
fn test_w123c_pad_default_and_named_lowers() {
    lower(r#"main() { println("x".padStart(3)) }"#).expect("缺省空格 padding 应可降低");
    lower(r#"main() { println("x".padEnd(5, padding: "ab")) }"#)
        .expect("命名 padding 应可降低");
}

#[test]
fn test_w123c_invalid_named_forms_rejected() {
    assert!(lower(r#"main() { println(String.join(["a"], ",")) }"#).is_err());
    assert!(lower(r#"main() { println(String.join(["a"], sep: ",")) }"#).is_err());
    assert!(lower(r#"main() { println("x".padStart(3, "0")) }"#).is_err());
    assert!(lower(r#"main() { println("a,b".split(",", maxSplits: 1).size) }"#).is_err());
}
