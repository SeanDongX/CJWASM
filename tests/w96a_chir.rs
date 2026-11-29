//! w96a 回归：容器语义残差两项。
//!
//! 覆盖：
//! - NF21：`ArrayList<T>.remove(Range)` 删除区间内元素（此前把 Range 值当索引，
//!   删除的是末尾元素）。区间删除应内联为左移循环（While），不再调用
//!   `__arraylist_remove`（单索引 remove 仍走运行时助手）。
//! - NF22：`HashSet<String>` 的 toArray/for-in 走插入序快照助手
//!   `__hashset_iter_array`（与用户 Hashable 键同路径），不再是桶扫描序；
//!   `HashSet<Int64>` 等普通键仍走桶扫描（不产生该助手调用）。

use cjwasm::ast::Type;
use cjwasm::chir::{lower_program, CHIRBlock, CHIRExpr, CHIRExprKind, CHIRProgram, CHIRStmt};

fn lower_ok(src: &str) -> CHIRProgram {
    let mut program = cjwasm::pipeline::parse_source(src).expect("parse ok");
    cjwasm::optimizer::optimize_program(&mut program);
    cjwasm::monomorph::monomorphize_program(&mut program);
    lower_program(&program).expect("lower ok")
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
        _ => {}
    }
}

fn has_while_in_main(p: &CHIRProgram) -> bool {
    let mut found = false;
    let mut walk = |e: &CHIRExpr| {
        if let CHIRExprKind::If { then_block, .. } = &e.kind {
            // 区间删除把左移循环放在 `if (st < en)` 的 then 块里。
            let mut inner_while = false;
            for s in &then_block.stmts {
                if matches!(s, CHIRStmt::While { .. }) {
                    inner_while = true;
                }
            }
            if inner_while {
                found = true;
            }
        }
    };
    visit_block(main_body(p), &mut walk);
    found
}

/// 计数 `__hashset_iter_array` 形态的调用：3 参数、第二参为 i32 常量 4（esize）、
/// 结果类型为 Array。
fn count_iter_array_calls(p: &CHIRProgram) -> usize {
    let mut n = 0usize;
    let mut walk = |e: &CHIRExpr| {
        if let CHIRExprKind::Call { args, .. } = &e.kind {
            if args.len() == 3
                && matches!(&args[1].kind, CHIRExprKind::Integer(4))
                && matches!(e.ty, Type::Array(_))
            {
                n += 1;
            }
        }
    };
    visit_block(main_body(p), &mut walk);
    n
}

#[test]
fn test_w96a_alist_remove_range_inline_shift() {
    // remove(Range)：内联左移循环（If 内含 While）；不再调用单索引 helper。
    let src = "import std.collection.*\nmain() {\n  let a = ArrayList<Int64>()\n\
               a.add(10)\n  a.add(20)\n  a.add(30)\n  a.remove(0..1)\n  println(a[0])\n}";
    let p = lower_ok(src);
    assert!(
        has_while_in_main(&p),
        "remove(Range) 应内联为区间左移循环（If 内 While）"
    );
}

#[test]
fn test_w96a_alist_remove_index_stays_helper() {
    // remove(Int64)：仍走单索引运行时助手，不内联循环。
    let src = "import std.collection.*\nmain() {\n  let a = ArrayList<Int64>()\n\
               a.add(10)\n  a.add(20)\n  a.remove(0)\n  println(a[0])\n}";
    let p = lower_ok(src);
    assert!(
        !has_while_in_main(&p),
        "remove(index) 不应内联区间左移循环（应走 __arraylist_remove）"
    );
}

#[test]
fn test_w96a_hset_str_toarray_insert_order() {
    // HashSet<String> 的 toArray + for-in 都走插入序快照助手（各一次）。
    let src = "import std.collection.*\nmain() {\n  let s = HashSet<String>()\n\
               s.add(\"a\")\n  s.add(\"b\")\n  let arr = s.toArray()\n\
               println(arr.size)\n  for (x in s) { println(x) }\n}";
    let p = lower_ok(src);
    assert!(
        count_iter_array_calls(&p) >= 2,
        "HashSet<String> 的 toArray 与 for-in 都应走 __hashset_iter_array"
    );
}

#[test]
fn test_w96a_hset_int_toarray_keeps_bucket_scan() {
    // HashSet<Int64> 的 toArray 仍走桶扫描（不产生 iter_array 助手调用）。
    let src = "import std.collection.*\nmain() {\n  let s = HashSet<Int64>()\n\
               s.add(1)\n  s.add(2)\n  let arr = s.toArray()\n  println(arr.size)\n}";
    let p = lower_ok(src);
    assert_eq!(
        count_iter_array_calls(&p),
        0,
        "HashSet<Int64> 的 toArray 不应走插入序快照助手"
    );
}
