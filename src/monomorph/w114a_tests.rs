//! w114a 回归测试：`Type<Args>.method<Params>` 显式/隐式泛型静态方法链。
//!
//! 覆盖三类既有缺口：
//! 1. 嵌套泛型方法类型实参 `make<Box<Int64>>` 被解析成 `<`/`>` 比较链
//!    （调用结果静态类型退化为 Bool，链式 `.get().get()` 读零值）；
//! 2. 结构体/枚举上的方法级泛型成员（lift 为 `Owner.method`）从未按方法实例化
//!    特化，`S.id<String>` / `SB.of<String>` 回退模板读零值；
//! 3. 静态泛型工厂的隐式嵌套推断（`G<Int64>.make(G<Int64>.make(7))`）。

use super::{monomorphize_program, AstWalk};
use crate::ast::{Expr, Program, Stmt};

fn mono(src: &str) -> Program {
    let mut program = crate::pipeline::parse_source_ast(src).expect("语法解析应成功");
    monomorphize_program(&mut program);
    program
}

fn has_fn(program: &Program, name: &str) -> bool {
    program.functions.iter().any(|f| f.name == name)
}

fn has_class(program: &Program, name: &str) -> bool {
    program.classes.iter().any(|c| c.name == name)
}

fn has_class_method(program: &Program, class: &str, method: &str) -> bool {
    program
        .classes
        .iter()
        .find(|c| c.name == class)
        .map_or(false, |c| c.methods.iter().any(|m| m.func.name == method))
}

const BOX_SRC: &str = "\
class Box<T> {
    Box(let v: T) {}
    static func make<U>(v: U): Box<U> { return Box<U>(v) }
    func get(): T { return v }
}
";

#[test]
fn w114a_parser_keeps_nested_generic_method_type_args() {
    // `make<Box<Int64>>` 必须解析为带类型实参的方法调用，而不是比较链。
    let program = crate::pipeline::parse_source_ast(&format!(
        "{}\nmain() {{ let a = Box<Int64>.make<Box<Int64>>(Box<Int64>(5))\n println(a.get().get()) }}\n",
        BOX_SRC
    ))
    .expect("parse");
    let main = program.functions.iter().find(|f| f.name == "main").unwrap();
    let mut found = false;
    for s in &main.body {
        s.walk(&mut |e: &Expr| {
            if let Expr::MethodCall {
                method,
                type_args: Some(tas),
                object,
                ..
            } = e
            {
                if method == "make"
                    && matches!(
                        tas.as_slice(),
                        [crate::ast::Type::Struct(n, args)]
                            if n == "Box" && args == &vec![crate::ast::Type::Int64]
                    )
                {
                    // 类型前缀 `Box<Int64>` 也应保留（Call 而非 Var）。
                    found = matches!(
                        object.as_ref(),
                        Expr::Call { name, type_args: Some(t), .. }
                            if name == "Box" && t == &vec![crate::ast::Type::Int64]
                    );
                }
            }
        });
    }
    assert!(found, "嵌套泛型方法类型实参未保留");
}

#[test]
fn w114a_class_static_generic_nested_instance() {
    let program = mono(&format!(
        "{}\nmain() {{\n let n = Box<Int64>.make<Box<Int64>>(Box<Int64>(5))\n println(n.get().get())\n}}\n",
        BOX_SRC
    ));
    assert!(has_class(&program, "Box$Int64"), "应生成 Box$Int64");
    assert!(has_class(&program, "Box$Box_Int64"), "应生成 Box$Box_Int64");
    assert!(
        has_class_method(&program, "Box$Int64", "Box$Int64.make$Box_Int64"),
        "应生成静态泛型方法 make$Box_Int64"
    );
}

#[test]
fn w114a_class_static_generic_implicit_nested_inference() {
    // 无显式方法类型实参：外层 U 由内层静态调用返回类型推断为 Box<Int64>。
    let program = mono(&format!(
        "{}\nmain() {{\n let n = Box<Int64>.make(Box<Int64>.make(7))\n println(n.get().get())\n}}\n",
        BOX_SRC
    ));
    assert!(
        has_class_method(&program, "Box$Int64", "Box$Int64.make$Box_Int64"),
        "隐式嵌套静态调用应推断出 make$Box_Int64"
    );
    assert!(has_class(&program, "Box$Box_Int64"));
}

#[test]
fn w114a_struct_generic_static_method_specialized() {
    let program = mono(
        "struct SB<T> {\n\
             let v: T\n\
             init(v: T) { this.v = v }\n\
             static func of<U>(x: U): SB<U> { return SB<U>(x) }\n\
             func get(): T { return v }\n\
         }\n\
         main() {\n\
             let a = SB<Int64>.of<String>(\"hi\")\n\
             println(a.get())\n\
             println(SB<Int64>.of<Int64>(5).get())\n\
         }\n",
    );
    assert!(program.structs.iter().any(|s| s.name == "SB$Int64"));
    assert!(program.structs.iter().any(|s| s.name == "SB$String"));
    assert!(has_fn(&program, "SB$Int64.of$String"), "应生成 SB$Int64.of$String");
    assert!(has_fn(&program, "SB$Int64.of$Int64"), "应生成 SB$Int64.of$Int64");
}

#[test]
fn w114a_nongeneric_struct_generic_static_method_specialized() {
    let program = mono(
        "struct S {\n\
             static func id<T>(x: T): T { return x }\n\
         }\n\
         main() {\n\
             println(S.id<String>(\"hi\"))\n\
             println(S.id<Int64>(5))\n\
         }\n",
    );
    assert!(has_fn(&program, "S.id$String"), "应生成 S.id$String");
    assert!(has_fn(&program, "S.id$Int64"), "应生成 S.id$Int64");
}

#[test]
fn w114a_enum_generic_static_method_specialized() {
    let program = mono(
        "enum E<T> {\n\
             | A(T)\n\
             | B\n\
             static func of<U>(x: U): E<U> { return E<U>.A(x) }\n\
         }\n\
         main() {\n\
             let a = E<Int64>.of<String>(\"hi\")\n\
             println(a)\n\
         }\n",
    );
    assert!(program.enums.iter().any(|e| e.name == "E$Int64"));
    assert!(program.enums.iter().any(|e| e.name == "E$String"));
    assert!(has_fn(&program, "E$Int64.of$String"), "应生成 E$Int64.of$String");
}

#[test]
fn w114a_nongeneric_enum_generic_static_method_specialized() {
    let program = mono(
        "enum E {\n\
             | A(Int64)\n\
             | B\n\
             static func make<T>(x: T): T { return x }\n\
         }\n\
         main() {\n\
             println(E.make<String>(\"hi\"))\n\
             println(E.make<Int64>(5))\n\
         }\n",
    );
    assert!(has_fn(&program, "E.make$String"), "应生成 E.make$String");
    assert!(has_fn(&program, "E.make$Int64"), "应生成 E.make$Int64");
}

#[test]
fn w114a_comparison_forms_unaffected() {
    // 普通比较（含链式）不应被误判为泛型调用。
    let program = crate::pipeline::parse_source_ast(
        "main() { let a = 1\n let b = 2\n println(a < b)\n println((a < b) == true) }\n",
    )
    .expect("普通比较应解析成功");
    let main = program.functions.iter().find(|f| f.name == "main").unwrap();
    let mut binary = 0;
    for s in &main.body {
        s.walk(&mut |e: &Expr| {
            if matches!(e, Expr::Binary { .. }) {
                binary += 1;
            }
        });
    }
    assert!(binary >= 2, "比较表达式应保持 Binary 形态");
    assert!(matches!(main.body.last(), Some(Stmt::Expr(_))));
}

#[test]
fn w114a_enum_ctor_type_args_rejected() {
    // 2.1.11.2(13)：枚举类型已给出时构造器后不能再写类型实参。
    let src = "enum E<T1, T2> {\n\
               | Year\n\
               | Month(T1)\n\
               }\n\
               main() { let t = E.Month<Int64, Bool>(1)\n println(t) }\n";
    assert!(
        crate::pipeline::parse_source_ast(src).is_err(),
        "枚举构造器后的泛型实参应被拒绝"
    );
}

#[test]
fn w114a_core_type_arg_box_accepted() {
    // std.core `Box` 可作为显式类型实参（a06_05 `T1.f<Box<Unit>>()`）。
    let src = "class T1 {\n\
                   public static func f<T>(): Int64 { return 11 }\n\
               }\n\
               main() { println(T1.f<Box<Unit>>()) }\n";
    let program = crate::pipeline::parse_source_ast(src).expect("parse");
    match crate::sema::validate_program(&program) {
        Ok(()) => {}
        Err(errs) => panic!(
            "Box<Unit> 作为类型实参不应报错: {:?}",
            errs.into_iter().map(|e| e.message).collect::<Vec<_>>()
        ),
    }
}

#[test]
fn w131c_generic_call_tuple_literal_infers_instance() {
    // w131c：元组字面量/无标注元组变量作泛型实参时，P3.1 推断须生成
    // `rev$Tuple_...` 单态实例（此前无实例，调用点读越界报 IndexOutOfBounds）。
    let src = "\
func rev<A, B>(p: (A, B)): (B, A) { (p[1], p[0]) }
main() {
    let r = rev((1, \"one\"))
    println(r[0])
    let t = (7, 8)
    let s = rev(t)
    println(s[0])
}
";
    let program = mono(src);
    let names: Vec<&str> = program.functions.iter().map(|f| f.name.as_str()).collect();
    assert!(
        names.contains(&"rev$Int64$String"),
        "缺少元组字面量实例，实际函数: {:?}",
        names
    );
    assert!(
        names.contains(&"rev$Int64$Int64"),
        "缺少无标注元组变量实例，实际函数: {:?}",
        names
    );
}
