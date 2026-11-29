//! w72b 回归：D4 泛型类前缀的泛型静态工厂 + D3 `iterator().enumerate()` 元组解构。
//!
//! 这些测试走 CHIR 后端（旧 CodeGen 路径不覆盖本修复）：
//! - D4：`Gen<Int64>.of<Int64>(7)` 折叠的 `Call{Gen,[Int64],[]}` receiver 必须
//!   驱动泛型类实例化（`Gen$String` 也须生成）且在单态化后保留类型实参。
//! - D3：`for ((i, x) in arr.iterator().enumerate())` 降低为带下标的数组迭代，
//!   元素以 `TupleNew([idx:i64, arr[idx]:T])` 构造（16B 元组）。

use cjwasm::chir::CHIRStmt;
use cjwasm::chir::CHIRExprKind;

const GEN2_SRC: &str = r#"
class Gen<T> {
    let v: T
    init(v: T) { this.v = v }
    public func get(): T { return v }
    public static func of<T>(x: T): Gen<T> {
        return Gen<T>(x)
    }
}
type II = Gen<Int64>
type IS = Gen<String>
main() {
    let a: II = Gen<Int64>.of<Int64>(7)
    let b: IS = Gen<String>.of<String>("hi")
    println(a.get())
    println(b.get())
}
"#;

const ENUM_SRC: &str = r#"
main() {
    let arr = ["x", "y", "z"]
    for ((i, v) in arr.iterator().enumerate()) {
        println("${i}:${v}")
    }
}
"#;

fn monomorphize(source: &str) -> cjwasm::ast::Program {
    let mut program = cjwasm::pipeline::parse_source(source).expect("parse ok");
    cjwasm::optimizer::optimize_program(&mut program);
    cjwasm::monomorph::monomorphize_program(&mut program);
    program
}

#[test]
fn test_w72b_generic_static_factory_instantiates_class_instances() {
    let program = monomorphize(GEN2_SRC);
    // 类前缀类型实参（String）必须驱动 Gen$String 实例化，否则 `Gen$String.of`
    // 不存在，调用落到泛型模板返回垃圾。
    assert!(
        program.classes.iter().any(|c| c.name == "Gen$String"),
        "expected Gen$String class instance, got: {:?}",
        program.classes.iter().map(|c| c.name.clone()).collect::<Vec<_>>()
    );
    assert!(program.classes.iter().any(|c| c.name == "Gen$Int64"));
    // 单态化后 receiver `Call{name:"Gen", type_args: Some([..])}` 的类型实参须保留。
    let main = program
        .functions
        .iter()
        .find(|f| f.name == "main")
        .expect("main");
    // 单态化后 `Gen<Int64>.of<Int64>(7)` 的两种合法形态（batch-72 合并后 w72c 的
    // 方法级改名 `of$Int64` 与 w72b 的 receiver 保留类型实参并存，二者的 CHIR
    // lowering 都解析到单态化 `Gen$Int64.of`；端到端行为由 b70_gen2 探针与
    // tests/examples/w72b_iter_static.cj 守住）：
    //   (a) MethodCall{object: Call{Gen, type_args:[Int64]}, method: "of"}
    //   (b) MethodCall{object: Call{Gen, type_args:[Int64]}, method: "of$Int64"}
    //   (c) 方法名被解析为含类前缀/类型实参的其它修饰名（只要 receiver 形态保留）。
    let mut saw_resolved_static_call = false;
    for stmt in &main.body {
        if let cjwasm::ast::Stmt::Let { value, .. } = stmt {
            if let cjwasm::ast::Expr::MethodCall { object, method, .. } = value {
                if method == "of" || method.starts_with("of$") || method.contains("Gen$") {
                    if let cjwasm::ast::Expr::Call { name, type_args, .. } = object.as_ref() {
                        if name == "Gen" && type_args.as_ref().map_or(false, |t| !t.is_empty()) {
                            saw_resolved_static_call = true;
                        }
                    }
                }
            }
        }
    }
    assert!(
        saw_resolved_static_call,
        "Gen<Int64>.of 调用在单态化后丢失 receiver 类型实参（main.body = {:#?})",
        main.body
    );
}

#[test]
fn test_w72b_enumerate_lowering_builds_tuple_elements() {
    let program = monomorphize(ENUM_SRC);
    let chir = cjwasm::chir::lower_program(&program).expect("chir lower ok");
    let main = chir
        .functions
        .iter()
        .find(|f| f.name == "main")
        .expect("main chir");
    // 在 main 的（嵌套）语句中寻找元素为 2 的 TupleNew，且第二个元素是 ArrayGet
    // （即 (idx, arr[idx]) 元组）。
    fn scan_block(block: &cjwasm::chir::CHIRBlock, found: &mut bool) {
        for stmt in &block.stmts {
            match stmt {
                CHIRStmt::Let { value, .. } | CHIRStmt::Expr(value) => scan_expr(value, found),
                CHIRStmt::Assign { value, .. } => scan_expr(value, found),
                CHIRStmt::Return(Some(value)) => scan_expr(value, found),
                CHIRStmt::While { cond, body } => {
                    scan_expr(cond, found);
                    scan_block(body, found);
                }
                CHIRStmt::Loop { body } => scan_block(body, found),
                _ => {}
            }
        }
        if let Some(result) = &block.result {
            scan_expr(result, found);
        }
    }
    fn scan_expr(expr: &cjwasm::chir::CHIRExpr, found: &mut bool) {
        match &expr.kind {
            CHIRExprKind::TupleNew { elements } => {
                if elements.len() == 2
                    && matches!(elements[1].kind, CHIRExprKind::ArrayGet { .. })
                {
                    *found = true;
                }
                for e in elements {
                    scan_expr(e, found);
                }
            }
            CHIRExprKind::Block(b) => scan_block(b, found),
            // w81b（R10）：语句被包在 `if(!__exc_flag)` 守卫内，需穿透。
            CHIRExprKind::If { cond, then_block, else_block } => {
                scan_expr(cond, found);
                scan_block(then_block, found);
                if let Some(eb) = else_block {
                    scan_block(eb, found);
                }
            }
            CHIRExprKind::Call { args, .. } | CHIRExprKind::CallIndirect { args, .. } => {
                for a in args {
                    scan_expr(a, found);
                }
            }
            _ => {}
        }
    }
    let mut found = false;
    scan_block(&main.body, &mut found);
    assert!(found, "enumerate 的 (idx, elem) TupleNew 元组未生成");
}
