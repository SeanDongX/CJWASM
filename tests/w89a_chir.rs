//! w89a 回归：枚举族收尾（D4/D5/D6/D9 + 负例 n03/n06/n07）。
//!
//! 覆盖：元组模式中的枚举变体子模式生成 tag 测试 + 载荷绑定（此前落到通配 →
//! `op_eq` 恒真、HashMap 键查找恒失败）、枚举实现接口的接口派发（唯一实现者
//! 静态回退）、元组-枚举 match 穷尽性、模式重复绑定名 / 无上界泛型比较 /
//! 未声明上界名三类负例。

use cjwasm::chir::{CHIRBlock, CHIRExpr, CHIRExprKind, CHIRStmt, CHIRTuplePatElem, CHIRPattern};

fn parse_ast(src: &str) -> cjwasm::ast::Program {
    cjwasm::pipeline::parse_source_ast(src).expect("parse ok")
}

/// 在更大栈上执行 lowering（调试构建的默认测试栈仅 2MB，递归 lowering 易溢出）。
fn with_big_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(f)
        .expect("spawn")
        .join()
        .expect("join")
}

fn lower_ok(src: &str) -> cjwasm::chir::CHIRProgram {
    let src = src.to_string();
    with_big_stack(move || {
        let mut program = cjwasm::pipeline::parse_source(&src).expect("parse ok");
        cjwasm::optimizer::optimize_program(&mut program);
        cjwasm::monomorph::monomorphize_program(&mut program);
        cjwasm::chir::lower_program(&program).expect("lower ok")
    })
}

fn sema_errors(src: &str) -> Vec<String> {
    let program = parse_ast(src);
    match cjwasm::sema::validate_program(&program) {
        Ok(()) => Vec::new(),
        Err(errs) => errs.into_iter().map(|e| e.message).collect(),
    }
}

// ── CHIR 模式遍历：查找元组模式中的枚举变体 tag/载荷元素 ──

fn pattern_has_tag(p: &CHIRPattern) -> bool {
    match p {
        CHIRPattern::Tuple { elements } => elements
            .iter()
            .any(|e| matches!(e, CHIRTuplePatElem::VariantTag { .. })),
        _ => false,
    }
}

fn pattern_has_payload(p: &CHIRPattern) -> bool {
    match p {
        CHIRPattern::Tuple { elements } => elements
            .iter()
            .any(|e| matches!(e, CHIRTuplePatElem::VariantPayload { .. })),
        _ => false,
    }
}

fn block_any(b: &CHIRBlock, f: &dyn Fn(&CHIRPattern) -> bool) -> bool {
    b.stmts.iter().any(|s| stmt_any(s, f))
        || b.result.as_deref().map_or(false, |e| expr_any(e, f))
}

fn stmt_any(s: &CHIRStmt, f: &dyn Fn(&CHIRPattern) -> bool) -> bool {
    match s {
        CHIRStmt::Let { value, .. } | CHIRStmt::Expr(value) => expr_any(value, f),
        CHIRStmt::Return(Some(value)) => expr_any(value, f),
        CHIRStmt::Assign { value, .. } => expr_any(value, f),
        CHIRStmt::While { cond, body } => expr_any(cond, f) || block_any(body, f),
        CHIRStmt::Loop { body } => block_any(body, f),
        _ => false,
    }
}

fn expr_any(e: &CHIRExpr, f: &dyn Fn(&CHIRPattern) -> bool) -> bool {
    match &e.kind {
        CHIRExprKind::Match { arms, .. } => arms
            .iter()
            .any(|a| f(&a.pattern) || block_any(&a.body, f)),
        CHIRExprKind::Block(b) => block_any(b, f),
        CHIRExprKind::If { cond, then_block, else_block } => {
            expr_any(cond, f)
                || block_any(then_block, f)
                || else_block.as_ref().map_or(false, |b| block_any(b, f))
        }
        _ => false,
    }
}

#[test]
fn test_w89a_enum_tuple_variant_pattern() {
    // D5：`case (A(a), A(b))` 必须降为「枚举 tag 测试 + 载荷绑定」，而非通配。
    let p = lower_ok(
        "enum E {\n A(Int64) | B\n public operator func ==(o: E): Bool {\n \
         match ((this, o)) {\n case (A(a), A(b)) => a == b\n case (B, B) => true\n \
         case _ => false\n }\n }\n}\nmain() { println(A(1) == A(2)) }",
    );
    let op_eq = p
        .functions
        .iter()
        .find(|f| f.name.ends_with(".op_eq") || f.name.contains(".op_eq"))
        .expect("应生成 op_eq 函数");
    assert!(
        block_any(&op_eq.body, &pattern_has_tag),
        "元组枚举变体应生成 VariantTag"
    );
    assert!(
        block_any(&op_eq.body, &pattern_has_payload),
        "变体载荷应生成 VariantPayload"
    );
}

#[test]
fn test_w89a_enum_tuple_match_compiles() {
    // D9：元组-枚举 match 在全部分量覆盖时应通过（不再误报未穷尽）。
    let errs = sema_errors(
        "enum T {\n None | Some(Int64)\n}\nfunc pair(x: T, y: T): String {\n \
         match ((x, y)) {\n case (None, None) => \"nn\"\n case (None, Some(_)) => \"ns\"\n \
         case (Some(_), Some(_)) => \"ss\"\n case (Some(_), None) => \"sn\"\n }\n}\n\
         main() { println(pair(None, None)) }",
    );
    assert!(errs.is_empty(), "合法元组-枚举 match 不应报错: {:?}", errs);
}

#[test]
fn test_w89a_enum_interface_dispatch_compiles() {
    // D4：枚举实现接口，经接口类型调用抽象方法/默认方法应可编译并产出合法 wasm。
    let wasm = with_big_stack(|| {
        cjwasm::pipeline::compile_source_to_wasm(
            "interface Named {\n func name(): String\n func greet(): String { \"hi ${name()}\" }\n}\n\
             enum Op <: Named {\n Add | Sub\n public func name(): String {\n \
             match (this) {\n case Add => \"add\"\n case Sub => \"sub\"\n }\n }\n}\n\
             main() {\n let n: Named = Add\n println(n.greet())\n }",
        )
        .expect("compile ok")
    });
    assert_eq!(&wasm[0..4], b"\0asm", "wasm 魔数");
}

#[test]
fn test_w89a_negative_dup_pattern_binding() {
    // n03：同一模式内重复绑定名 `case A(x, x)` 应拒绝。
    let errs = sema_errors(
        "enum E {\n A(Int64, Int64) | B\n}\nmain() {\n let e = A(1, 2)\n \
         match (e) {\n case A(x, x) => println(\"${x}\")\n case B => println(\"b\")\n }\n}",
    );
    assert!(
        errs.iter().any(|m| m.contains("重复定义")),
        "重复绑定名应报错: {:?}",
        errs
    );
}

#[test]
fn test_w89a_negative_unbounded_generic_lt() {
    // n06：无约束泛型类型参数上使用 `<` 应拒绝。
    let errs = sema_errors(
        "func lt<T>(a: T, b: T): Bool {\n a < b\n}\nmain() { println(lt(1, 2)) }",
    );
    assert!(
        errs.iter().any(|m| m.contains("Generics-T")),
        "无上界泛型比较应报错: {:?}",
        errs
    );
}

#[test]
fn test_w89a_negative_unknown_bound() {
    // n07：`where T <: NoSuchIface`（未声明的接口）应拒绝。
    let errs = sema_errors(
        "func f<T>(x: T): T where T <: NoSuchIface {\n x\n}\nmain() { println(f(1)) }",
    );
    assert!(
        errs.iter().any(|m| m.contains("未声明的类型") && m.contains("NoSuchIface")),
        "未声明的上界名应报错: {:?}",
        errs
    );
}
