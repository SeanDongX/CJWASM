//! w73b 回归：累积遗留边（5 项）。
//!
//! - 项 1：`HashMap.remove` 返回 `Option<V>`（类型推断），且 lowering 走
//!   contains + remove 助手装箱（不再是裸 i64）。
//! - 项 2：迭代器值 `Iterator<T>`（`next(): Option<T>`、`enumerate()`）。
//! - 项 3：`Gen<String>.of("hi")` 按实参推断方法级类型参数，生成 `of$String`。
//! - 项 4：`d.map<Int64>({ s => s.size })` 的 λ 形参类型从实例化签名注入。
//! - 项 5：返回闭包的函数（柯里化）在 CHIR 下合成正确签名的 `__lambda_N`。

use cjwasm::ast::{Expr, Type};
use cjwasm::chir::TypeInferenceContext;

fn monomorphize(source: &str) -> cjwasm::ast::Program {
    let mut program = cjwasm::pipeline::parse_source(source).expect("parse ok");
    cjwasm::optimizer::optimize_program(&mut program);
    cjwasm::monomorph::monomorphize_program(&mut program);
    program
}

fn method_call(obj: &str, method: &str, args: Vec<Expr>) -> Expr {
    Expr::MethodCall {
        object: Box::new(Expr::Var(obj.to_string())),
        method: method.to_string(),
        args,
        named_args: vec![],
        type_args: None,
        optional: false,
    }
}

#[test]
fn test_w73b_hashmap_remove_is_option() {
    let mut ctx = TypeInferenceContext::new();
    ctx.add_local(
        "m".to_string(),
        Type::Map(Box::new(Type::String), Box::new(Type::Int64)),
    );
    let call = method_call("m", "remove", vec![Expr::String("k".to_string())]);
    let ty = ctx.infer_expr(&call).expect("infer ok");
    assert_eq!(
        ty,
        Type::Option(Box::new(Type::Int64)),
        "HashMap.remove 应推断为 Option<V>"
    );
    // Struct("HashMap",[K,V]) 形态同样如此
    let mut ctx2 = TypeInferenceContext::new();
    ctx2.add_local(
        "m".to_string(),
        Type::Struct("HashMap".to_string(), vec![Type::Int64, Type::String]),
    );
    let ty2 = ctx2
        .infer_expr(&method_call("m", "remove", vec![Expr::Integer(1)]))
        .expect("infer ok");
    assert_eq!(ty2, Type::Option(Box::new(Type::String)));
}

#[test]
fn test_w73b_iterator_value_types() {
    let mut ctx = TypeInferenceContext::new();
    ctx.add_local(
        "it".to_string(),
        Type::Struct("Iterator".to_string(), vec![Type::Int64]),
    );
    let next = ctx
        .infer_expr(&method_call("it", "next", vec![]))
        .expect("next infer");
    assert_eq!(next, Type::Option(Box::new(Type::Int64)));
    let enum_it = ctx
        .infer_expr(&method_call("it", "enumerate", vec![]))
        .expect("enumerate infer");
    assert_eq!(
        enum_it,
        Type::Struct(
            "Enumerator".to_string(),
            vec![Type::Tuple(vec![Type::Int64, Type::Int64])]
        )
    );
    // 枚举迭代器 next() → Option<(Int64,T)>
    let mut ctx_e = TypeInferenceContext::new();
    ctx_e.add_local("e".to_string(), enum_it);
    let enext = ctx_e
        .infer_expr(&method_call("e", "next", vec![]))
        .expect("enum next infer");
    assert_eq!(
        enext,
        Type::Option(Box::new(Type::Tuple(vec![Type::Int64, Type::Int64])))
    );
    // 数组 iterator() → Iterator<T>
    ctx.add_local("a".to_string(), Type::Array(Box::new(Type::String)));
    let iter = ctx
        .infer_expr(&method_call("a", "iterator", vec![]))
        .expect("iterator infer");
    assert_eq!(iter, Type::Struct("Iterator".to_string(), vec![Type::String]));
}

#[test]
fn test_w73b_static_factory_infers_method_type_args() {
    let src = r#"
class Gen<T> {
    let v: T
    init(v: T) { this.v = v }
    func get(): T { return v }
    static func of<U>(x: U): Gen<U> { return Gen<U>(x) }
}
main() {
    let a = Gen<Int64>.of(7)
    let b = Gen<String>.of("hi")
    println(a.get())
    println(b.get())
}
"#;
    let program = monomorphize(src);
    let gen_string = program
        .classes
        .iter()
        .find(|c| c.name == "Gen$String")
        .expect("Gen$String class instance");
    // 隐式方法级类型实参必须生成 `of$String`（否则调用落到未特化模板）。
    assert!(
        gen_string.methods.iter().any(|m| m.func.name.ends_with("of$String")),
        "expected Gen$String.of$String, got: {:?}",
        gen_string
            .methods
            .iter()
            .map(|m| m.func.name.clone())
            .collect::<Vec<_>>()
    );
    let gen_int = program
        .classes
        .iter()
        .find(|c| c.name == "Gen$Int64")
        .expect("Gen$Int64 class instance");
    assert!(gen_int.methods.iter().any(|m| m.func.name.ends_with("of$Int64")));
    // 链式 `Gen<String>.of("hi").get()` 的 receiver 类型必须解析为 Gen<String>。
    let ctx = TypeInferenceContext::from_program(&program);
    let main = program.functions.iter().find(|f| f.name == "main").expect("main");
    let mut saw_string_receiver = false;
    for stmt in &main.body {
        if let cjwasm::ast::Stmt::Let { value, .. } = stmt {
            if let Expr::MethodCall { object, method, .. } = value {
                if method == "of" {
                    if let Expr::Call {
                        name,
                        type_args: Some(tas),
                        ..
                    } = object.as_ref()
                    {
                        if name == "Gen" && tas == &vec![Type::String] {
                            let ty = ctx.infer_expr(value).expect("of infer");
                            assert_eq!(
                                ty,
                                Type::Struct("Gen".to_string(), vec![Type::String]),
                                "Gen<String>.of(\"hi\") 的返回类型应为 Gen<String>"
                            );
                            saw_string_receiver = true;
                        }
                    }
                }
            }
        }
    }
    assert!(saw_string_receiver, "未找到 Gen<String>.of 调用点");
}

#[test]
fn test_w73b_lambda_param_injected_from_instantiated_signature() {
    let src = r#"
class Box<T> {
    let v: T
    init(v: T) { this.v = v }
    func map<U>(f: (T) -> U): Box<U> { return Box<U>(f(v)) }
    func get(): T { return v }
}
main() {
    let d = Box<String>("hello")
    let r = d.map<Int64>({ s => s.size })
    println(r.get())
}
"#;
    let program = monomorphize(src);
    let chir = cjwasm::chir::lower_program(&program).expect("chir lower ok");
    let lam = chir
        .functions
        .iter()
        .find(|f| f.name.starts_with("__lambda_"))
        .expect("synthesized lambda");
    // λ ABI：首参 __env(i32)，其后为声明的形参 s: String。
    assert_eq!(lam.params.len(), 2, "lambda params = {:?}", lam.params);
    assert_eq!(lam.params[0].ty, Type::Int32);
    assert_eq!(
        lam.params[1].ty,
        Type::String,
        "λ 形参 s 应按 Box<String>.map 签名注入为 String"
    );
    assert_eq!(lam.return_ty, Type::Int64, "λ 返回类型应为 Int64");
}

#[test]
fn test_w73b_returned_closure_curried() {
    let src = r#"
func addTo(a: Int64): (Int64) -> Int64 {
    return { b => a + b }
}
main() {
    let f: (Int64) -> Int64 = addTo(5)
    println(f(10))
}
"#;
    let program = monomorphize(src);
    let chir = cjwasm::chir::lower_program(&program).expect("chir lower ok");
    let lam = chir
        .functions
        .iter()
        .find(|f| f.name.starts_with("__lambda_"))
        .expect("synthesized lambda");
    // [__env:i32, b:i64] -> i64（返回闭包被提升为闭包对象）
    assert_eq!(lam.params.len(), 2, "lambda params = {:?}", lam.params);
    assert_eq!(lam.params[0].ty, Type::Int32);
    assert_eq!(lam.params[1].ty, Type::Int64);
    assert_eq!(lam.return_ty, Type::Int64);
    assert_eq!(lam.return_wasm_ty, wasm_encoder::ValType::I64);
}
