//! w124c 回归测试：接口继承同名同签名函数返回类型冲突（6.2.3(3)）。

use super::validate_program;

fn parse(source: &str) -> crate::ast::Program {
    crate::pipeline::parse_source_ast(source).expect("语法解析应成功")
}

fn messages(program: &crate::ast::Program) -> Vec<String> {
    match validate_program(program) {
        Ok(()) => Vec::new(),
        Err(errs) => errs.into_iter().map(|e| e.message).collect(),
    }
}

fn has(errs: &[String], needle: &str) -> bool {
    errs.iter().any(|m| m.contains(needle))
}

/// 多父接口继承同名同签名但返回类型不成子类型关系 → 拒收。
#[test]
fn w124c_iface_multi_parent_return_conflict() {
    let p = parse(
        "interface A { func f(x: Int64): Int64 }\n\
         interface B { func f(x: Int64): String }\n\
         interface C <: A & B {}\n\
         main() { println(1) }\n",
    );
    let errs = messages(&p);
    assert!(
        has(&errs, "返回类型不一致且不成子类型关系"),
        "返回类型冲突应拒收: {:?}",
        errs
    );
}

/// 子接口自身声明覆盖父接口同名同签名但返回类型冲突 → 拒收。
#[test]
fn w124c_iface_own_override_return_conflict() {
    let p = parse(
        "interface A { func f(x: Int64): Int64 }\n\
         interface C <: A { func f(x: Int64): String }\n\
         main() { println(1) }\n",
    );
    let errs = messages(&p);
    assert!(
        has(&errs, "返回类型不一致且不成子类型关系"),
        "自身覆盖返回类型冲突应拒收: {:?}",
        errs
    );
}

/// 协变返回（子类返回类型 <: 父类）→ 放行。
#[test]
fn w124c_iface_covariant_return_ok() {
    let p = parse(
        "open class Base {}\n\
         class Sub <: Base {}\n\
         interface A { func f(): Base }\n\
         interface B { func f(): Sub }\n\
         interface C <: A & B {}\n\
         main() { println(1) }\n",
    );
    let errs = messages(&p);
    assert!(
        !has(&errs, "返回类型不一致且不成子类型关系"),
        "协变返回应放行: {:?}",
        errs
    );
}

/// 同名但参数不同（重载）→ 放行。
#[test]
fn w124c_iface_param_overload_ok() {
    let p = parse(
        "interface A { func f(x: Int64): Int64 }\n\
         interface B { func f(x: String): Int64 }\n\
         interface C <: A & B {}\n\
         main() { println(1) }\n",
    );
    let errs = messages(&p);
    assert!(
        !has(&errs, "返回类型不一致且不成子类型关系"),
        "参数不同视为重载，应放行: {:?}",
        errs
    );
}

/// 泛型父接口继承（类型实参代入复杂）→ 保守跳过，不误报。
#[test]
fn w124c_generic_iface_inheritance_skipped() {
    let p = parse(
        "interface A<T> { func f(x: Int64): T }\n\
         interface B<T> { func f(x: Int64): T }\n\
         interface C<T> <: A<T> & B<T> {}\n\
         main() { println(1) }\n",
    );
    let errs = messages(&p);
    assert!(
        !has(&errs, "返回类型不一致且不成子类型关系"),
        "泛型接口继承应保守放行: {:?}",
        errs
    );
}
