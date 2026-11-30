//! w111a 回归测试：batch-110 探底 XXXI 的 8 个 sema 过接受负例。
//!
//! 每项同时给出相邻的合法形态，确保收紧只拒绝负例而不误伤正例：
//! 1. 泛型枚举变体显式类型实参下的载荷类型（n01）；
//! 2. 泛型接口实例化的赋值匹配（n02）；
//! 3. match 守卫必须为 Bool（n03）；
//! 4. HashSet.remove 返回 Bool（n04）；
//! 5. HashMap.addIfAbsent 返回 Option<V>（n05）；
//! 6. `is` 类型实参个数（n07）；
//! 7. 解包出的枚举值不能参与算术运算（n09）；
//! 8. 字符串插值枚举须实现 ToString（n10）。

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

#[test]
fn w111a_n01_generic_enum_payload_type_arg() {
    let bad = parse(
        "enum GBox<T> {\n    | V(T)\n    | Empty\n}\n\
         main() { let x: GBox<Int64> = GBox<Int64>.V(\"str\")\n println(x) }\n",
    );
    let errs = messages(&bad);
    assert!(
        has(&errs, "关联值类型不匹配"),
        "GBox<Int64>.V(\"str\") 应被判为载荷类型不匹配: {:?}",
        errs
    );

    let ok = parse(
        "enum GBox<T> {\n    | V(T)\n    | Empty\n}\n\
         main() { let x: GBox<Int64> = GBox<Int64>.V(1)\n println(x) }\n",
    );
    assert!(
        !has(&messages(&ok), "关联值类型不匹配"),
        "GBox<Int64>.V(1) 不应报载荷类型不匹配: {:?}",
        messages(&ok)
    );
}

#[test]
fn w111a_n02_generic_interface_instantiation() {
    let bad = parse(
        "interface Getter<T> { func get(): T }\n\
         enum E<T> <: Getter<T> {\n    | G(T)\n\
         public func get(): T { match (this) { case G(v) => v } }\n}\n\
         main() { let g: Getter<Int64> = E<String>.G(\"q\")\n println(g.get()) }\n",
    );
    let errs = messages(&bad);
    assert!(
        has(&errs, "泛型父接口的类型实参不匹配"),
        "E<String> 赋给 Getter<Int64> 应被拒绝: {:?}",
        errs
    );

    let ok = parse(
        "interface Getter<T> { func get(): T }\n\
         enum E<T> <: Getter<T> {\n    | G(T)\n\
         public func get(): T { match (this) { case G(v) => v } }\n}\n\
         main() { let g: Getter<Int64> = E<Int64>.G(1)\n println(g.get()) }\n",
    );
    assert!(
        !has(&messages(&ok), "泛型父接口的类型实参不匹配"),
        "E<Int64> 赋给 Getter<Int64> 不应误报: {:?}",
        messages(&ok)
    );
}

#[test]
fn w111a_n03_match_guard_not_bool() {
    // 模式绑定变量 n 的类型来自选择子（Int64），守卫 `where n` 非 Bool。
    let bad = parse(
        "main() {\n for (v in [1, 2, 3]) {\n  match (v) {\n   case n where n => println(\"${n}\")\n   case _ => println(\"x\")\n  }\n }\n}\n",
    );
    let errs = messages(&bad);
    assert!(
        has(&errs, "模式守卫必须为 Bool"),
        "绑定了 Int64 的守卫应被判为非 Bool: {:?}",
        errs
    );

    let ok = parse(
        "main() {\n for (v in [1, 2, 3]) {\n  match (v) {\n   case n where n > 0 => println(\"${n}\")\n   case _ => println(\"x\")\n  }\n }\n}\n",
    );
    assert!(
        !has(&messages(&ok), "模式守卫必须为 Bool"),
        "Bool 守卫不应误报: {:?}",
        messages(&ok)
    );
}

#[test]
fn w111a_n04_hashset_remove_returns_bool() {
    let bad = parse(
        "main() {\n let s = HashSet<Int64>()\n s.add(1)\n let x: Int64 = s.remove(1)\n println(x)\n}\n",
    );
    let errs = messages(&bad);
    assert!(
        has(&errs, "值类型 Bool"),
        "HashSet.remove 返回 Bool，赋给 Int64 应被拒绝: {:?}",
        errs
    );

    let ok = parse(
        "main() {\n let s = HashSet<Int64>()\n s.add(1)\n let x: Bool = s.remove(1)\n println(x)\n}\n",
    );
    assert!(
        !has(&messages(&ok), "值类型 Bool"),
        "Bool 接收 HashSet.remove 不应误报: {:?}",
        messages(&ok)
    );
}

#[test]
fn w111a_n05_addifabsent_returns_option() {
    let bad = parse(
        "main() {\n let m = HashMap<String, Int64>()\n let x: Int64 = m.addIfAbsent(\"k\", 1)\n println(x)\n}\n",
    );
    let errs = messages(&bad);
    assert!(
        has(&errs, "Option"),
        "HashMap.addIfAbsent 返回 Option<V>，赋给 Int64 应被拒绝: {:?}",
        errs
    );

    let ok = parse(
        "main() {\n let m = HashMap<String, Int64>()\n let x: Option<Int64> = m.addIfAbsent(\"k\", 1)\n println(x)\n}\n",
    );
    assert!(
        !has(&messages(&ok), "Option"),
        "Option<Int64> 接收 addIfAbsent 不应误报: {:?}",
        messages(&ok)
    );
}

#[test]
fn w111a_n07_is_type_arg_count() {
    let bad = parse(
        "struct SWrap<T> {\n    SWrap(let v: T) {}\n}\n\
         main() { let w = SWrap<Int64>(5)\n println(w is SWrap<Int64, String>) }\n",
    );
    let errs = messages(&bad);
    assert!(
        has(&errs, "type argument's number does not match"),
        "SWrap<Int64, String> 的实参个数应被拒绝: {:?}",
        errs
    );

    let ok = parse(
        "struct SWrap<T> {\n    SWrap(let v: T) {}\n}\n\
         main() { let w = SWrap<Int64>(5)\n println(w is SWrap<Int64>) }\n",
    );
    assert!(
        !has(&messages(&ok), "type argument's number does not match"),
        "SWrap<Int64> 不应误报: {:?}",
        messages(&ok)
    );
}

#[test]
fn w111a_n09_unwrapped_enum_arithmetic() {
    // Option<Box<Int64>> 解包后 v 是枚举值，不能与 Int64 相加。
    let bad = parse(
        "enum Box<T> {\n    | B(T)\n    | N\n}\n\
         main() {\n let o: Option<Box<Int64>> = Some(Box<Int64>.B(1))\n\
         match (o) {\n  case Some(v) => println(v + 1)\n  case None => println(\"n\")\n }\n}\n",
    );
    let errs = messages(&bad);
    assert!(
        has(&errs, "invalid binary operator '+'"),
        "枚举值 + Int64 应被判为非法二元运算: {:?}",
        errs
    );

    // 解包后继续解构到 Int64 载荷即为合法整数运算。
    let ok = parse(
        "enum Num {\n    | N(Int64)\n    | Z\n}\n\
         main() {\n let o: Option<Num> = Some(Num.N(1))\n\
         let r = match (o) {\n  case Some(v) => match (v) { case N(n) => n + 1 case Z => 0 }\n  case None => 0\n }\n\
         println(r)\n}\n",
    );
    assert!(
        !has(&messages(&ok), "invalid binary operator '+'"),
        "解构出 Int64 后的加法不应误报: {:?}",
        messages(&ok)
    );
}

#[test]
fn w111a_n10_interp_enum_requires_tostring() {
    let bad = parse(
        "enum Box<T> {\n    | B(T)\n    | N\n}\n\
         main() { let b = Box<Int64>.B(1)\n println(\"${b}\") }\n",
    );
    let errs = messages(&bad);
    assert!(
        has(&errs, "ToString"),
        "未实现 ToString 的枚举插值应被拒绝: {:?}",
        errs
    );

    // 显式实现 ToString 的枚举可插值。
    let ok = parse(
        "enum Shade <: ToString {\n    | Dark\n\
         public func toString(): String { \"dark\" }\n}\n\
         main() { println(\"${Shade.Dark}\") }\n",
    );
    assert!(
        !has(&messages(&ok), "ToString"),
        "实现 ToString 的枚举插值不应误报: {:?}",
        messages(&ok)
    );
}

#[test]
fn w111a_n10_derive_tostring_enum_ok() {
    // @Derive[ToString] 派生的枚举同样满足插值要求（parser 补入 ToString 约束）。
    let ok = parse(
        "@Derive[ToString]\nenum Color {\n    | Red\n    | Rgb(Int64, Int64, Int64)\n}\n\
         main() { println(\"${Color.Red}\") }\n",
    );
    assert!(
        !has(&messages(&ok), "ToString"),
        "@Derive[ToString] 枚举插值不应误报: {:?}",
        messages(&ok)
    );
}
