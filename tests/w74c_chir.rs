//! w74c 回归：杂项（D6 泛型枚举经泛型类字段单态化、D8 嵌套元组二级索引、
//! D9 函数别名导入调用）。

use cjwasm::ast::{Expr, Type};
use cjwasm::chir::TypeInferenceContext;

fn monomorphize(source: &str) -> cjwasm::ast::Program {
    let mut program = cjwasm::pipeline::parse_source(source).expect("parse ok");
    cjwasm::optimizer::optimize_program(&mut program);
    cjwasm::monomorph::monomorphize_program(&mut program);
    program
}

/// D6：泛型枚举经泛型类字段持有（局部无类型注解）时，也必须特化出
/// `Rslt$Int64$String` 枚举定义与 `Rslt$Int64$String.render` 方法。
#[test]
fn test_w74c_generic_enum_field_drives_specialization() {
    let src = r#"
enum Rslt<T, E> where T <: ToString, E <: ToString {
    | Ok(T)
    | Err(E)
    func render(): String {
        match (this) {
            case Ok(v) => "ok:" + v.toString()
            case Err(e) => "err:" + e.toString()
        }
    }
}
class Holder<T, E> where T <: ToString, E <: ToString {
    let r: Rslt<T, E>
    init(r: Rslt<T, E>) { this.r = r }
    public func show(): String { return r.render() }
}
main() {
    let h = Holder<Int64, String>(Rslt<Int64, String>.Ok(7))
    println(h.show())
}
"#;
    let program = monomorphize(src);
    assert!(
        program.enums.iter().any(|e| e.name == "Rslt$Int64$String"),
        "应有 Rslt$Int64$String 枚举实例，实际: {:?}",
        program.enums.iter().map(|e| e.name.clone()).collect::<Vec<_>>()
    );
    assert!(
        program
            .functions
            .iter()
            .any(|f| f.name == "Rslt$Int64$String.render"),
        "应有 Rslt$Int64$String.render 特化方法，实际: {:?}",
        program
            .functions
            .iter()
            .filter(|f| f.name.contains("render"))
            .map(|f| f.name.clone())
            .collect::<Vec<_>>()
    );
    // 特化方法的 this 形参类型应为具体类型而非 TypeParam。
    let spec = program
        .functions
        .iter()
        .find(|f| f.name == "Rslt$Int64$String.render")
        .unwrap();
    assert_eq!(
        spec.params[0].ty,
        Type::Struct("Rslt".to_string(), vec![Type::Int64, Type::String]),
        "特化 render 的 this 应为 Rslt<Int64,String>"
    );
}

/// D8：嵌套元组二级索引的类型推断按实际字面量下标取元素类型。
#[test]
fn test_w74c_nested_tuple_index_inference() {
    let mut ctx = TypeInferenceContext::new();
    // nt: (Int64, (Int64, String))
    ctx.add_local(
        "nt".to_string(),
        Type::Tuple(vec![
            Type::Int64,
            Type::Tuple(vec![Type::Int64, Type::String]),
        ]),
    );
    let inner = Expr::Index {
        array: Box::new(Expr::Var("nt".to_string())),
        index: Box::new(Expr::Integer(1)),
    };
    let inner_ty = ctx.infer_expr(&inner).expect("nt[1] infer");
    assert_eq!(
        inner_ty,
        Type::Tuple(vec![Type::Int64, Type::String]),
        "nt[1] 应推断为 (Int64, String)"
    );
    let outer = Expr::Index {
        array: Box::new(inner),
        index: Box::new(Expr::Integer(0)),
    };
    assert_eq!(
        ctx.infer_expr(&outer).expect("nt[1][0] infer"),
        Type::Int64,
        "nt[1][0] 应推断为 Int64"
    );
}

/// D9：`import pkg.mod.fn as alias` 的别名调用，类型推断应解析回真实符号签名。
#[test]
fn test_w74c_import_alias_call_inference() {
    let src = r#"
package demo
import demo.mod.triple as t3
main() {
    println(t3(5))
}
"#;
    let mut program = cjwasm::pipeline::parse_source(src).expect("parse ok");
    // 追加 triple 的真实定义（模拟另一模块被合并进函数表）。
    let triple_src = r#"
package demo.mod
public func triple(x: Int64): Int64 { return x * 3 }
"#;
    let mut sub = cjwasm::pipeline::parse_source(triple_src).expect("parse sub ok");
    program.functions.append(&mut sub.functions);
    cjwasm::optimizer::optimize_program(&mut program);
    let ctx = TypeInferenceContext::from_program(&program);
    assert_eq!(ctx.canon_name("t3"), "triple", "别名应解析为真实符号名");
    let call = Expr::Call {
        name: "t3".to_string(),
        type_args: None,
        args: vec![Expr::Integer(5)],
        named_args: vec![],
    };
    assert_eq!(
        ctx.infer_expr(&call).expect("t3(5) infer"),
        Type::Int64,
        "别名调用 t3(5) 应推断为 Int64（triple 的真实返回类型）"
    );
}
