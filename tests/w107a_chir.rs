//! w107a 回归：Float16 容器元素精度。
//! - 容器槽位按 f64 位型存储浮点值；Float16 元素读取时须经 `__f16_round`
//!   舍回 half 精度（此前直出 f32 值：`list[0]+list[1]` = 0.300049 vs cjc 0.299805）；
//! - `ArrayList<Float16>.toArray()` / `HashSet<Float16>.toArray()` 与
//!   `HashMap<K, Float16>.values()` 的快照须把 f64 位型槽解码为 f32（此前
//!   I64→I32 截断取低 32 位 → 垃圾/`-0.000000`）；Float32 同源缺陷一并修复。
//!
//! 断言按「形状」而非函数索引：`__f16_round` 调用的特征为「单实参且实参是
//! F64→F32 Cast」（解码后舍入）；Float32 路径没有该形状；快照路径有
//! F64→F32 Cast + 转换循环。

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

/// 单实参调用且实参为 F64→F32 Cast —— `__f16_round` 解码链的形状。
fn is_f16_round_shape(e: &CHIRExpr) -> bool {
    if let CHIRExprKind::Call { args, .. } = &e.kind {
        if args.len() == 1 {
            if let CHIRExprKind::Cast { from_ty, to_ty, .. } = &args[0].kind {
                return *from_ty == wasm_encoder::ValType::F64
                    && *to_ty == wasm_encoder::ValType::F32;
            }
        }
    }
    false
}

fn count_f64_to_f32_casts(p: &CHIRProgram) -> usize {
    let mut n = 0;
    visit_block(main_body(p), &mut |e| {
        if let CHIRExprKind::Cast { from_ty, to_ty, .. } = &e.kind {
            if *from_ty == wasm_encoder::ValType::F64 && *to_ty == wasm_encoder::ValType::F32 {
                n += 1;
            }
        }
    });
    n
}

#[test]
fn test_w107a_float16_container_get_rounds() {
    let src = "import std.collection.*\n\
        main() {\n\
            let list = ArrayList<Float16>()\n\
            list.add(0.1)\n\
            let x: Float16 = list[0] + list[1]\n\
            println(x.toString())\n\
        }";
    let p = lower_ok(src);
    let mut hits = 0;
    visit_block(main_body(&p), &mut |e| {
        if is_f16_round_shape(e) {
            hits += 1;
        }
    });
    // 两次下标读各一次解码舍入（`list[0]`、`list[1]`）。
    assert!(hits >= 2, "Float16 容器读取应含 __f16_round 解码链，实得 {hits}");
}

#[test]
fn test_w107a_float32_container_no_round() {
    let src = "import std.collection.*\n\
        main() {\n\
            let list = ArrayList<Float32>()\n\
            list.add(0.1)\n\
            let x: Float32 = list[0] + list[1]\n\
            println(x.toString())\n\
        }";
    let p = lower_ok(src);
    let mut hits = 0;
    visit_block(main_body(&p), &mut |e| {
        if is_f16_round_shape(e) {
            hits += 1;
        }
    });
    assert_eq!(hits, 0, "Float32 容器读取不应含 half 舍入");
    // 槽位解码本身仍为 F64→F32（精确降级）。
    assert!(count_f64_to_f32_casts(&p) >= 2, "Float32 读取应有 F64→F32 解码");
}

#[test]
fn test_w107a_toarray_float16_decodes() {
    let src = "import std.collection.*\n\
        main() {\n\
            let list = ArrayList<Float16>()\n\
            list.add(0.1)\n\
            let arr = list.toArray()\n\
            println((arr[0] + arr[1]).toString())\n\
        }";
    let p = lower_ok(src);
    // 快照转换块：F64→F32 Cast（此前是无 Cast 的 I64→I32 截断）。
    assert!(
        count_f64_to_f32_casts(&p) >= 1,
        "Float16 toArray 应含 F64→F32 槽位解码"
    );
}

#[test]
fn test_w107a_hashmap_values_float16_decodes() {
    let src = "import std.collection.*\n\
        main() {\n\
            let m = HashMap<Int64, Float16>()\n\
            m[1] = 0.1\n\
            var s: Float16 = 0.0\n\
            for (v in m.values()) { s = s + v }\n\
            println(s.toString())\n\
        }";
    let p = lower_ok(src);
    assert!(
        count_f64_to_f32_casts(&p) >= 1,
        "HashMap<_, Float16>.values() 应含 F64→F32 槽位解码"
    );
}

#[test]
fn test_w107a_int_container_toarray_unchanged() {
    let src = "import std.collection.*\n\
        main() {\n\
            let list = ArrayList<Int64>([1, 2])\n\
            let arr = list.toArray()\n\
            println((arr[0] + arr[1]).toString())\n\
        }";
    let p = lower_ok(src);
    assert_eq!(
        count_f64_to_f32_casts(&p),
        0,
        "Int64 容器快照不应引入浮点解码"
    );
}
