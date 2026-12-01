//! w122a 回归测试：多接口同名静态方法消歧（泛型接口变体，cjc 1.0.5 实测）。
//!
//! - `class C <: I1<Int64> & I2<Int64>` 且两接口同名同签名默认静态方法时，
//!   类自身提供实现即合法（cjc 接受；此前 cjwasm 误报“多默认实现冲突”）；
//! - 类未提供实现 → 拒收（cjc：interface function 'f' must be implemented）；
//! - 类提供同名但参数类型不匹配的实现 → 拒收；
//! - 无类参与时显式 `I1<Int64>.f(...)` / `I2<Int64>.f(...)` 前缀调用合法。

use super::validate_program;

fn messages(source: &str) -> Vec<String> {
    let program = crate::pipeline::parse_source_ast(source).expect("语法解析应成功");
    match validate_program(&program) {
        Ok(()) => Vec::new(),
        Err(errs) => errs.into_iter().map(|e| e.message).collect(),
    }
}

fn has(errs: &[String], needle: &str) -> bool {
    errs.iter().any(|m| m.contains(needle))
}

#[test]
fn w122a_generic_multi_iface_static_own_impl_accepted() {
    let src = "\
interface I1<T> { static func f(x: T): T { return x } }
interface I2<T> { static func f(x: T): T { return x } }
class C <: I1<Int64> & I2<Int64> {
    public init() {}
    public static func f(x: Int64): Int64 { return x * 10 }
}
main() {
    println(I1<Int64>.f(1))
    println(I2<Int64>.f(2))
    println(C.f(3))
}
";
    let errs = messages(src);
    assert!(
        errs.is_empty(),
        "类提供同名同签名静态实现应消解泛型接口菱形默认冲突: {:?}",
        errs
    );
}

#[test]
fn w122a_generic_multi_iface_static_no_impl_rejected() {
    let src = "\
interface I1<T> { static func f(x: T): T { return x } }
interface I2<T> { static func f(x: T): T { return x } }
class C <: I1<Int64> & I2<Int64> {
    public init() {}
}
main() {
    println(I1<Int64>.f(1))
}
";
    let errs = messages(src);
    assert!(
        has(&errs, "默认实现") || has(&errs, "多个父接口"),
        "类未实现同名静态默认方法应拒收: {:?}",
        errs
    );
}

#[test]
fn w122a_generic_multi_iface_static_wrong_type_rejected() {
    let src = "\
interface I1<T> { static func f(x: T): T { return x } }
interface I2<T> { static func f(x: T): T { return x } }
class C <: I1<Int64> & I2<Int64> {
    public init() {}
    public static func f(x: String): String { return x }
}
main() {
    println(I1<Int64>.f(1))
}
";
    let errs = messages(src);
    assert!(
        !errs.is_empty(),
        "类实现参数类型不匹配时仍应拒收（不能消解默认冲突）"
    );
}

#[test]
fn w122a_generic_multi_iface_static_distinct_args_accepted() {
    // 同名静态默认方法在不同类型实参下签名不同（f(Int64) / f(String)），
    // 不构成“同名同签名”冲突，类无需自行实现（cjc 接受）。
    let src = "\
interface I1<T> { static func f(x: T): T { return x } }
interface I2<T> { static func f(x: T): T { return x } }
class C <: I1<Int64> & I2<String> {
    public init() {}
}
main() {
    println(I1<Int64>.f(1))
    println(I2<String>.f(\"a\"))
}
";
    let errs = messages(src);
    assert!(
        errs.is_empty(),
        "同名但代入后签名不同的静态默认方法不应判为冲突: {:?}",
        errs
    );
}

#[test]
fn w122a_explicit_generic_iface_prefix_accepted() {
    let src = "\
interface I1<T> { static func f(x: T): T { return x } }
interface I2<T> { static func f(x: T): T { return x } }
main() {
    println(I1<Int64>.f(1))
    println(I2<String>.f(\"a\"))
}
";
    let errs = messages(src);
    assert!(
        errs.is_empty(),
        "无类参与时显式泛型接口前缀调用应无歧义: {:?}",
        errs
    );
}
