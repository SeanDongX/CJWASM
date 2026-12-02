//! w123b 回归测试：容器 `get` 家族的 Option 返回类型与字段写入可写性
//! （cjc 1.0.5 实测）。
//!
//! - `Array/ArrayList/HashMap.get` 返回 `Option<T>`，越界/缺失为 `None`；
//! - `getOrThrow`/`unwrap`/`getOrDefault` 返回载荷 `T`；
//! - Option 值上访问字段非法（cjc：'x' is not a member of enum 'Option<...>'），
//!   故 `a.get(0).x = v` 一律拒收；
//! - `a.get(0).getOrThrow().x = v` 仅当元素为 class（引用类型）时合法。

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

const DECL: &str = "import std.collection.*\n\
class C { public var x: Int64 = 0; public init() {} }\n\
struct S { public var x: Int64; init(a: Int64) { x = a } }\n";

#[test]
fn w123b_arraylist_get_field_write_rejected() {
    // 元素为 class：Option<C> 不是 C，字段写入拒收（cjc：'x' is not a member
    // of enum 'Option<Class-C>'）。
    let src = format!(
        "{}main() {{\n let cs = ArrayList<C>()\n cs.add(C())\n cs.get(0).x = 9\n }}\n",
        DECL
    );
    let errs = messages(&parse(&src));
    assert!(
        has(&errs, "Option 值上没有可写字段"),
        "ArrayList<C>.get(0).x 应拒收: {:?}",
        errs
    );

    // 元素为 struct：get 的临时拷贝不可写（cjc：cannot assign to immutable value）。
    let src = format!(
        "{}main() {{\n let ss = ArrayList<S>()\n ss.add(S(1))\n ss.get(0).x = 9\n }}\n",
        DECL
    );
    let errs = messages(&parse(&src));
    assert!(
        has(&errs, "不可变值（S）上的字段不能被赋值"),
        "ArrayList<S>.get(0).x 应拒收: {:?}",
        errs
    );

    // `let s = a.get(0)` 绑定为 Option 值（载荷 struct 拷贝），字段同样不可写
    // （既有 let 绑定不可变结构体判定拒收）。
    let src = format!(
        "{}main() {{\n let ss = ArrayList<S>()\n ss.add(S(1))\n let s = ss.get(0)\n s.x = 9\n }}\n",
        DECL
    );
    let errs = messages(&parse(&src));
    assert!(
        has(&errs, "不能被赋值"),
        "let s = ArrayList<S>.get(0); s.x 应拒收: {:?}",
        errs
    );
}

#[test]
fn w123b_hashmap_get_field_write_rejected() {
    let src = format!(
        "{}main() {{\n let m = HashMap<String, C>()\n m[\"k\"] = C()\n m.get(\"k\").x = 5\n }}\n",
        DECL
    );
    let errs = messages(&parse(&src));
    assert!(
        has(&errs, "Option 值上没有可写字段"),
        "HashMap<String,C>.get(\"k\").x 应拒收: {:?}",
        errs
    );

    let src = format!(
        "{}main() {{\n let m = HashMap<String, S>()\n m[\"k\"] = S(1)\n m.get(\"k\").x = 5\n }}\n",
        DECL
    );
    let errs = messages(&parse(&src));
    assert!(
        has(&errs, "不可变值（S）上的字段不能被赋值"),
        "HashMap<String,S>.get(\"k\").x 应拒收: {:?}",
        errs
    );
}

#[test]
fn w123b_get_or_throw_write_reference_only() {
    // getOrThrow 返回载荷：class 元素可写（cjc 接受）。
    let src = format!(
        "{}main() {{\n let cs = ArrayList<C>()\n cs.add(C())\n cs.get(0).getOrThrow().x = 9\n }}\n",
        DECL
    );
    let errs = messages(&parse(&src));
    assert!(
        errs.is_empty(),
        "ArrayList<C>.get(0).getOrThrow().x 应放行: {:?}",
        errs
    );

    // struct 元素仍是临时值，拒收（cjc：cannot assign to immutable value）。
    let src = format!(
        "{}main() {{\n let ss = ArrayList<S>()\n ss.add(S(1))\n ss.get(0).getOrThrow().x = 9\n }}\n",
        DECL
    );
    let errs = messages(&parse(&src));
    assert!(
        has(&errs, "不可变值（S）上的字段不能被赋值"),
        "ArrayList<S>.get(0).getOrThrow().x 应拒收: {:?}",
        errs
    );

    let src = format!(
        "{}main() {{\n let m = HashMap<String, C>()\n m[\"k\"] = C()\n m.get(\"k\").getOrThrow().x = 5\n }}\n",
        DECL
    );
    let errs = messages(&parse(&src));
    assert!(
        errs.is_empty(),
        "HashMap<String,C>.get(\"k\").getOrThrow().x 应放行: {:?}",
        errs
    );
}

#[test]
fn w123b_get_reads_still_accepted() {
    // 读取侧不受可写性判定影响。
    let src = format!(
        "{}main() {{\n let a = ArrayList<Int64>()\n a.add(3)\n println(a.get(0).getOrThrow())\n \
         println(a.get(0) ?? 0)\n let m = HashMap<String, Int64>()\n m[\"k\"] = 5\n \
         println(m.get(\"k\").getOrThrow())\n println(m.get(\"nope\") ?? 9)\n }}\n",
        DECL
    );
    let errs = messages(&parse(&src));
    assert!(errs.is_empty(), "get 读取消费点应放行: {:?}", errs);
}
