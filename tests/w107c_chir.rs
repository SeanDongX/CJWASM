//! w107c 回归：
//! - struct/class static func 体内 λ 的裸 static 字段/静态方法引用须按所属类
//!   的静态作用域降低（直连 `__static_<Cls>_<f>` 全局槽），且 λ 合成返回类型
//!   按 static 成员真实类型推断（此前回落 Int32 → call_indirect 签名失配 trap）；
//! - 泛型类型的单态化实例（`G$Int64`）的 static 字段与基类型 `G` 共享同一
//!   模块级全局槽（cjc：static 成员不依赖泛型参数，全体实例共用一份）。

use cjwasm::chir::{CHIRBlock, CHIRExpr, CHIRExprKind, CHIRProgram, CHIRStmt};

fn lower_ok(src: &str) -> CHIRProgram {
    // 调试构建默认测试栈仅 2MB，递归 lowering 易溢出；在 32MB 栈上执行。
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
        CHIRExprKind::Call { args, .. } => {
            for a in args {
                visit_expr(a, f);
            }
        }
        CHIRExprKind::Block(b) => visit_block(b, f),
        _ => {}
    }
}

fn globals_of(f: &cjwasm::chir::CHIRFunction) -> Vec<String> {
    let mut out = Vec::new();
    visit_block(&f.body, &mut |e| {
        if let CHIRExprKind::Global(n) = &e.kind {
            out.push(n.clone());
        }
    });
    out
}

#[test]
fn w107c_struct_static_lambda_reads_static_global() {
    let p = lower_ok(
        "struct S {\n static var v: Int64 = 10\n static func make(): () -> Int64 {\n  return { => v + 1 }\n }\n}\nmain() {\n let f = S.make()\n println(f())\n}",
    );
    let lam = p
        .functions
        .iter()
        .find(|f| f.name.starts_with("__lambda_"))
        .expect("应生成 λ 合成函数");
    assert_eq!(lam.return_ty, cjwasm::ast::Type::Int64);
    assert!(
        globals_of(lam).iter().any(|g| g == "__static_S_v"),
        "λ 体内裸 static 字段应直连 __static_S_v 全局槽，实际 {:?}",
        globals_of(lam)
    );
}

#[test]
fn w107c_class_static_lambda_reads_static_global() {
    let p = lower_ok(
        "class C {\n static var v: Int64 = 10\n static func make(): () -> Int64 {\n  return { => v + 1 }\n }\n}\nmain() {\n let f = C.make()\n println(f())\n}",
    );
    let lam = p
        .functions
        .iter()
        .find(|f| f.name.starts_with("__lambda_"))
        .expect("应生成 λ 合成函数");
    assert_eq!(lam.return_ty, cjwasm::ast::Type::Int64);
    assert!(
        globals_of(lam).iter().any(|g| g == "__static_C_v"),
        "class static λ 应直连 __static_C_v，实际 {:?}",
        globals_of(lam)
    );
}

#[test]
fn w107c_generic_instance_static_uses_base_slot() {
    // `G$Int64` 的 static 字段槽须归一到基类型 `G`（cjc 共享语义）。
    let p = lower_ok(
        "struct G<T> {\n var x: T\n init(x: T) { this.x = x }\n static var n: Int64 = 0\n static func bump(x: T): Int64 {\n  n += 1\n  return n\n }\n}\nmain() {\n let a = G<Int64>(0)\n let b = G<String>(\"s\")\n println(G<Int64>.bump(a.x))\n println(G<String>.bump(b.x))\n}",
    );
    for name in ["G$Int64.bump", "G$String.bump"] {
        let f = p
            .functions
            .iter()
            .find(|f| f.name == name)
            .unwrap_or_else(|| panic!("应生成单态化实例函数 {name}"));
        let gs = globals_of(f);
        assert!(
            gs.iter().any(|g| g == "__static_G_n"),
            "{name} 的 static 字段应共享基类型槽 __static_G_n，实际 {gs:?}"
        );
        assert!(
            !gs.iter().any(|g| g == "__static_G$Int64_n" || g == "__static_G$String_n"),
            "{name} 不应使用实例私有 static 槽，实际 {gs:?}"
        );
    }
    assert!(
        p.functions
            .iter()
            .any(|f| f.name == "G.__static_fields_init"),
        "泛型基类型的 static 字段初始化器应生成一次（G.__static_fields_init）"
    );
    assert!(
        !p.functions
            .iter()
            .any(|f| f.name.ends_with(".__static_fields_init") && f.name.contains('$')),
        "单态化实例不应各自生成 static 字段初始化器"
    );
}

#[test]
fn w107c_generic_static_lambda_reads_base_slot() {
    let p = lower_ok(
        "struct G<T> {\n static var v: Int64 = 5\n static func make(x: T): () -> Int64 {\n  return { => v + 2 }\n }\n}\nmain() {\n let f = G<Int64>.make(0)\n println(f())\n}",
    );
    let lam = p
        .functions
        .iter()
        .find(|f| f.name.starts_with("__lambda_"))
        .expect("应生成 λ 合成函数");
    assert_eq!(lam.return_ty, cjwasm::ast::Type::Int64);
    let gs = globals_of(lam);
    assert!(
        gs.iter().any(|g| g == "__static_G_v"),
        "泛型实例 static λ 应共享基类型槽 __static_G_v，实际 {gs:?}"
    );
    assert!(
        !gs.iter().any(|g| g.contains("$")),
        "泛型实例 static λ 不应使用实例私有 static 槽，实际 {gs:?}"
    );
}
