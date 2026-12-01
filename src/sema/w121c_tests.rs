//! w121c 回归测试：非左值右值上的字段赋值规则（cjc 1.0.5 实测）。
//!
//! - 值类型（struct）右值（函数调用/构造/下标/if/match 结果）上的字段写入非法
//!   （cjc：cannot assign to immutable value）；
//! - class/interface 为引用类型，可经临时引用修改成员（cjc 接受）；
//! - 右值上的**数组元素**写入仍合法（`f().arr[0] = v`、`f()[0] = v`）；
//! - 以局部变量为根的字段链写入合法。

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

const P_DECL: &str = "struct P { var x: Int64; init(a: Int64) { x = a } }\n";

#[test]
fn w121c_struct_rvalue_field_write_rejected() {
    // Array<P> 元素（下标结果）的字段不可写。
    let src = format!(
        "{}main() {{\n var arr = Array<P>(1, repeat: P(0))\n arr[0].x = 5\n }}\n",
        P_DECL
    );
    let errs = messages(&parse(&src));
    assert!(
        has(&errs, "不可变值（P）上的字段不能被赋值"),
        "Array 元素字段写入应拒收: {:?}",
        errs
    );

    // 函数调用返回 struct 的字段不可写。
    let src = format!(
        "{}func f(): P {{ P(1) }}\nmain() {{\n f().x = 5\n }}\n",
        P_DECL
    );
    let errs = messages(&parse(&src));
    assert!(
        has(&errs, "不可变值（P）上的字段不能被赋值"),
        "调用结果字段写入应拒收: {:?}",
        errs
    );

    // 构造调用结果的字段不可写。
    let src = format!("{}main() {{\n P(1).x = 5\n }}\n", P_DECL);
    let errs = messages(&parse(&src));
    assert!(
        has(&errs, "不可变值（P）上的字段不能被赋值"),
        "构造结果字段写入应拒收: {:?}",
        errs
    );
}

#[test]
fn w121c_container_value_field_write_rejected() {
    // ArrayList<P> 元素字段不可写。
    let src = format!(
        "import std.collection.*\n{}main() {{\n var al = ArrayList<P>()\n al.add(P(1))\n al[0].x = 5\n }}\n",
        P_DECL
    );
    let errs = messages(&parse(&src));
    assert!(
        has(&errs, "不可变值（P）上的字段不能被赋值"),
        "ArrayList 元素字段写入应拒收: {:?}",
        errs
    );

    // HashMap<String, P> 值类型元素字段不可写。
    let src = format!(
        "import std.collection.*\n{}main() {{\n var m = HashMap<String, P>()\n m[\"k\"] = P(1)\n m[\"k\"].x = 5\n }}\n",
        P_DECL
    );
    let errs = messages(&parse(&src));
    assert!(
        has(&errs, "不可变值（P）上的字段不能被赋值"),
        "HashMap 值类型元素字段写入应拒收: {:?}",
        errs
    );
}

#[test]
fn w121c_control_expr_field_write_rejected() {
    // if 表达式结果不能作为字段赋值基础。
    let src = format!(
        "{}main() {{\n (if (true) {{ P(1) }} else {{ P(2) }}).x = 3\n }}\n",
        P_DECL
    );
    let errs = messages(&parse(&src));
    assert!(
        has(&errs, "控制流表达式的结果不能作为赋值目标基础"),
        "if 表达式字段写入应拒收: {:?}",
        errs
    );
}

#[test]
fn w121c_class_ref_and_place_writes_accepted() {
    // class 为引用类型：经函数调用结果修改成员合法。
    let class_src = "class C { public var x: Int64 = 0 }\n\
         func getC(): C { C() }\n\
         main() {\n getC().x = 5\n println(getC().x)\n }\n";
    let errs = messages(&parse(class_src));
    assert!(
        !has(&errs, "不能被赋值"),
        "class 引用经调用结果写成员应合法: {:?}",
        errs
    );

    // class 的 struct 字段是共享对象中的位置：`getC().field.x = v` 合法。
    let class_field = format!(
        "{}class C {{ public var field: P = P(1) }}\nfunc getC(): C {{ C() }}\nmain() {{\n getC().field.x = 5\n println(getC().field.x)\n }}\n",
        P_DECL
    );
    let errs = messages(&parse(&class_field));
    assert!(
        !has(&errs, "不能被赋值"),
        "class 的 struct 字段经调用结果写入应合法: {:?}",
        errs
    );

    // 右值上的数组元素写入仍合法。
    let arr_src = "struct Q { var arr: Array<Int64>; init() { arr = [1,2] } }\n\
         func f(): Q { Q() }\n\
         main() {\n f().arr[0] = 5\n println(f().arr[0])\n }\n";
    let errs = messages(&parse(arr_src));
    assert!(
        !has(&errs, "不能被赋值"),
        "右值上的数组元素写入应合法: {:?}",
        errs
    );

    // 局部变量为根的嵌套字段链写入合法。
    let nested = "struct Inner { var x: Int64; init() { x = 1 } }\n\
         struct Outer { var i: Inner; init() { i = Inner() } }\n\
         main() {\n var o = Outer()\n o.i.x = 42\n println(o.i.x)\n }\n";
    let errs = messages(&parse(nested));
    assert!(
        !has(&errs, "不能被赋值"),
        "局部变量嵌套字段写入应合法: {:?}",
        errs
    );
}
