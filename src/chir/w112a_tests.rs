//! w112a：泛型 class 运行期 type-id 判型（`x is C<Int64>` / `x is C<String>`）。
//!
//! 泛型 class 的每个可见单态化实例（`C$Int64` / `C$String`）在 `program.classes`
//! 中各有独立下标，运行期对象头写入该实例的 type-id。`is C<Int64>` 的目标静态
//! 类型是 `Struct("C", [Int64])`（模板名 + 实参），此前直接以模板名 `C` 求
//! accepted_ids（模板不进入实例祖先链）→ 命中不了任何实例 id → 恒 false。
//! 修复：与虚派发 `dispatch_class_name` 同源，把带实参的目标解析到已存在的
//! 特化名后再比对 / 建祖先链。本模块按下形状断言：`is C<X>` 的判型只引用
//! `C$X` 的 type-id，不引用其他实例化的 id。

use crate::ast::Program;
use crate::chir::lower_expr::CLASS_TYPE_ID_BASE;
use crate::chir::{CHIRBlock, CHIRExpr, CHIRExprKind, CHIRProgram, CHIRStmt};

/// 解析 + 优化 + 单态化 + 降低（在足够大的栈上运行，规避深层递归溢出）。
fn build(src: &str) -> (Program, CHIRProgram) {
    let src = src.to_string();
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(move || {
            let mut program = crate::pipeline::parse_source(&src).expect("parse ok");
            crate::optimizer::optimize_program(&mut program);
            crate::monomorph::monomorphize_program(&mut program);
            let chir = crate::chir::lower_program(&program).expect("lower ok");
            (program, chir)
        })
        .expect("spawn")
        .join()
        .expect("join")
}

/// 单态化后某类名在 `program.classes` 中的运行期 type-id（基址 + 下标）。
fn class_id(program: &Program, name: &str) -> i64 {
    let idx = program
        .classes
        .iter()
        .position(|c| c.name == name)
        .unwrap_or_else(|| panic!("未找到单态化类 {name}（现有：{:?}）", class_names(program)));
    CLASS_TYPE_ID_BASE as i64 + idx as i64
}

fn class_names(program: &Program) -> Vec<String> {
    program.classes.iter().map(|c| c.name.clone()).collect()
}

fn main_body(p: &CHIRProgram) -> &CHIRBlock {
    &p.functions
        .iter()
        .find(|f| f.name == "main")
        .expect("main 函数")
        .body
}

/// 收集「RHS 为 >= 基址的整数常量」的 `Eq` 比较——即类/接口 type-id 判型链
/// （`lower_any_box_is` 的 `eq(rtti, id)` 与 `build_is_subtype_chain` 的
/// `eq(tag, id)` 都把 id 放在右操作数）。内建盒 tag 等小常量由 >= 基址过滤排除。
fn type_test_ids(p: &CHIRProgram) -> Vec<i64> {
    let mut out: Vec<i64> = Vec::new();
    visit_block(main_body(p), &mut |e| {
        if let CHIRExprKind::Binary { op: crate::ast::BinOp::Eq, right, .. } = &e.kind {
            if let CHIRExprKind::Integer(v) = &right.kind {
                if *v >= CLASS_TYPE_ID_BASE as i64 {
                    out.push(*v);
                }
            }
        }
    });
    out.sort_unstable();
    out.dedup();
    out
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

/// 两个泛型 class 实例化存在且拿到互不相同的 type-id（前置条件）。
#[test]
fn test_w112a_generic_instances_have_distinct_ids() {
    let (program, _chir) = build(
        "class C<T> {\n  C(let v: T) {}\n}\n\
         main() {\n  let a = C<Int64>(1)\n  let s = C<String>(\"x\")\n  \
         let x: Any = a\n  println(x is C<Int64>)\n}\n",
    );
    let c_int = class_id(&program, "C$Int64");
    let c_str = class_id(&program, "C$String");
    assert_ne!(c_int, c_str, "C<Int64> 与 C<String> 应有不同运行期 type-id");
    assert!(c_int >= CLASS_TYPE_ID_BASE as i64);
    assert!(c_str >= CLASS_TYPE_ID_BASE as i64);
}

/// `x is C<Int64>`（Any 盒主体）只引用 C$Int64 的 type-id，不引用 C$String。
#[test]
fn test_w112a_any_is_selects_int64_instantiation() {
    let (program, chir) = build(
        "class C<T> {\n  C(let v: T) {}\n}\n\
         main() {\n  let a = C<Int64>(1)\n  let s = C<String>(\"x\")\n  \
         let x: Any = a\n  println(x is C<Int64>)\n}\n",
    );
    let c_int = class_id(&program, "C$Int64");
    let c_str = class_id(&program, "C$String");
    let ids = type_test_ids(&chir);
    assert!(ids.contains(&c_int), "is C<Int64> 应比对 C$Int64 的 id {c_int}，实际 {ids:?}");
    assert!(!ids.contains(&c_str), "is C<Int64> 不得比对 C$String 的 id {c_str}，实际 {ids:?}");
}

/// `x is C<String>` 对称：只引用 C$String 的 type-id。
#[test]
fn test_w112a_any_is_selects_string_instantiation() {
    let (program, chir) = build(
        "class C<T> {\n  C(let v: T) {}\n}\n\
         main() {\n  let a = C<Int64>(1)\n  let s = C<String>(\"x\")\n  \
         let x: Any = s\n  println(x is C<String>)\n}\n",
    );
    let c_int = class_id(&program, "C$Int64");
    let c_str = class_id(&program, "C$String");
    let ids = type_test_ids(&chir);
    assert!(ids.contains(&c_str), "is C<String> 应比对 C$String 的 id {c_str}，实际 {ids:?}");
    assert!(!ids.contains(&c_int), "is C<String> 不得比对 C$Int64 的 id {c_int}，实际 {ids:?}");
}

/// 泛型 class 继承链：`E<Int64> <: D`，`e is E<Int64>`（非 Any，带 RTTI 头）
/// 只比对 E$Int64 的 id，不比对同类其他实例 E$String。
#[test]
fn test_w112a_nonany_is_generic_subclass_selects_instantiation() {
    let (program, chir) = build(
        "open class D {\n  D() {}\n}\n\
         class E<T> <: D {\n  E(let v: T) { super() }\n}\n\
         main() {\n  let e = E<Int64>(3)\n  let s = E<String>(\"y\")\n  \
         println(e is E<Int64>)\n}\n",
    );
    let e_int = class_id(&program, "E$Int64");
    let e_str = class_id(&program, "E$String");
    let ids = type_test_ids(&chir);
    assert!(ids.contains(&e_int), "e is E<Int64> 应比对 E$Int64 的 id {e_int}，实际 {ids:?}");
    assert!(!ids.contains(&e_str), "e is E<Int64> 不得比对 E$String 的 id {e_str}，实际 {ids:?}");
}
