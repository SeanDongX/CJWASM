//! w113a 回归测试：batch-112b 递延的 8 支 sema GAP（n01–n08）与泛型模板体 `is`。
//!
//! 覆盖：
//! 1. `is` 右操作数裸泛型名（n01）；
//! 2. Option 值算术（n02/n04）与关系运算（n03）；
//! 3. 枚举变体构造算术（n05）；
//! 4. static 字段依赖类型形参（n06）；
//! 5. 带载荷枚举变体缺/多实参（n07）；
//! 6. 成员位 `@DeriveOrder`（n08，解析期）；
//! 7. 泛型模板体内 `x is C<T>` 的单态化代换。
//!
//! 每项同时给出相邻合法形态，确保收紧只拒绝负例而误伤正例。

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

// ─── n01：`is` 右操作数裸泛型名 ───────────────────────────────────────────

#[test]
fn w113a_n01_is_bare_generic_rejected() {
    let bad = parse(
        "enum E<T> { | A(T) | B }\n\
         main() { let x = E<Int64>.A(1)\n println(x is E) }\n",
    );
    let errs = messages(&bad);
    assert!(
        has(&errs, "generic type should be used with type argument"),
        "bare `x is E` 应被拒绝: {:?}",
        errs
    );

    let ok = parse(
        "enum E<T> { | A(T) | B }\n\
         main() { let x = E<Int64>.A(1)\n println(x is E<Int64>) }\n",
    );
    assert!(
        !has(
            &messages(&ok),
            "generic type should be used with type argument"
        ),
        "带类型实参的 `is E<Int64>` 不应误报: {:?}",
        messages(&ok)
    );
}

#[test]
fn w113a_n01_is_bare_generic_class_and_builtin() {
    for src in [
        "class C<T> { C(let v: T) {} }\nmain() { let x = C<Int64>(1)\n println(x is C) }\n",
        "main() { let o: Option<Int64> = Some(1)\n println(o is Option) }\n",
        "main() { let r = 1..2\n println(r is Range) }\n",
    ] {
        let errs = messages(&parse(src));
        assert!(
            has(&errs, "generic type should be used with type argument"),
            "裸泛型 `is` 应被拒绝: {} => {:?}",
            src,
            errs
        );
    }
}

// ─── n02/n03/n04：Option 算术 / 关系运算 ──────────────────────────────────

#[test]
fn w113a_n02_n04_option_arithmetic_rejected() {
    for src in [
        "main() { let o: Option<Int64> = Some(1)\n println(o + 1) }\n",
        "main() { println(Some(1) + 1) }\n",
        "main() { let o: Option<Int64> = Some(1)\n println(o - 1) }\n",
        "main() { let o: Option<Int64> = Some(1)\n println(o * 2) }\n",
    ] {
        let errs = messages(&parse(src));
        assert!(
            has(&errs, "invalid binary operator"),
            "Option 算术应被拒绝: {} => {:?}",
            src,
            errs
        );
    }
}

#[test]
fn w113a_n03_option_relational_rejected_equality_ok() {
    let bad = parse(
        "main() { let o: Option<Int64> = Some(1)\n println(o > 0) }\n",
    );
    assert!(
        has(&messages(&bad), "invalid binary operator"),
        "Option 关系运算应被拒绝: {:?}",
        messages(&bad)
    );
    // 相等/不等由 Option 的 Equatable 支持，cjc 接受。
    let ok = parse(
        "main() { let o: Option<Int64> = Some(1)\n println(o == 1)\n println(o != Some(2)) }\n",
    );
    assert!(
        !has(&messages(&ok), "invalid binary operator"),
        "Option 相等比较不应误报: {:?}",
        messages(&ok)
    );
}

// ─── n05：枚举变体构造算术 ────────────────────────────────────────────────

#[test]
fn w113a_n05_enum_variant_arith_rejected() {
    let bad = parse(
        "enum E { | A | B }\nmain() { println(E.A + E.B) }\n",
    );
    assert!(
        has(&messages(&bad), "invalid binary operator"),
        "枚举变体算术应被拒绝: {:?}",
        messages(&bad)
    );
    // 枚举值解构出 Int64 载荷后的算术合法。
    let ok = parse(
        "enum Num { | N(Int64) | Z }\n\
         main() { let e = Num.N(1)\n let r = match (e) { case N(n) => n + 1 case Z => 0 }\n println(r) }\n",
    );
    assert!(
        !has(&messages(&ok), "invalid binary operator"),
        "解构载荷后的算术不应误报: {:?}",
        messages(&ok)
    );
}

// ─── n06：static 字段依赖类型形参 ─────────────────────────────────────────

#[test]
fn w113a_n06_static_field_type_param_rejected() {
    let bad = parse(
        "class C<T> {\n    static let x: T = 1\n}\nmain() { println(C<Int64>.x) }\n",
    );
    assert!(
        has(&messages(&bad), "static member cannot depend on generic parameter"),
        "static 字段使用类型形参应被拒绝: {:?}",
        messages(&bad)
    );
    let ok = parse(
        "class C<T> {\n    static let y: Int64 = 7\n    C() {}\n}\nmain() { println(C<Int64>.y) }\n",
    );
    assert!(
        !has(&messages(&ok), "static member cannot depend on generic parameter"),
        "static 字段使用具体类型不应误报: {:?}",
        messages(&ok)
    );
}

// ─── n07：带载荷枚举变体实参个数 ──────────────────────────────────────────

#[test]
fn w113a_n07_variant_payload_arity() {
    let bad = parse(
        "enum E<T> { | A(T) | B }\n\
         main() { let x = E<Int64>.A()\n println(x is E<Int64>) }\n",
    );
    assert!(
        has(&messages(&bad), "缺少关联值实参"),
        "带载荷变体缺实参应被拒绝: {:?}",
        messages(&bad)
    );
    let extra = parse(
        "enum E { | A(Int64) | B }\nmain() { println(E.B(1)) }\n",
    );
    assert!(
        has(&messages(&extra), "不接受关联值实参"),
        "无载荷变体带实参应被拒绝: {:?}",
        messages(&extra)
    );
    let ok = parse(
        "enum E<T> { | A(T) | B }\n\
         main() { let x = E<Int64>.A(1)\n let y = E<Int64>.B\n println(x is E<Int64>)\n println(y is E<Int64>) }\n",
    );
    assert!(
        !has(&messages(&ok), "关联值实参"),
        "正确实参个数的变体构造不应误报: {:?}",
        messages(&ok)
    );
}

// ─── n08：成员位 @DeriveOrder（解析期）────────────────────────────────────

#[test]
fn w113a_n08_member_derive_order() {
    // 未列全成员 → 拒绝（cjc: Not all attributes included）。
    let bad = "import std.deriving.*\n\
         @Derive[ToString]\nstruct S {\n    @DeriveOrder[b, a]\n    let a: Int64\n    let b: Int64\n    let c: Int64\n\
         init(a: Int64, b: Int64, c: Int64) { this.a = a; this.b = b; this.c = c }\n}\n\
         main() { println(S(1, 2, 3)) }\n";
    let err = crate::pipeline::parse_source_ast(bad);
    assert!(err.is_err(), "成员位 @DeriveOrder 未列全成员应被拒绝");

    // 完整成员位顺序 → 接受。
    let ok = "import std.deriving.*\n\
         @Derive[ToString]\nstruct S {\n    @DeriveOrder[b, a, c]\n    let a: Int64\n    let b: Int64\n    let c: Int64\n\
         init(a: Int64, b: Int64, c: Int64) { this.a = a; this.b = b; this.c = c }\n}\n\
         main() { println(S(1, 2, 3)) }\n";
    assert!(
        crate::pipeline::parse_source_ast(ok).is_ok(),
        "合法成员位 @DeriveOrder 应被接受"
    );

    // 声明位 + 成员位重复应用 → 拒绝（cjc: DeriveOrder should be only applied once）。
    let dup = "import std.deriving.*\n\
         @Derive[ToString]\n@DeriveOrder[b, a, c]\nstruct S {\n    @DeriveOrder[b, a, c]\n    let a: Int64\n    let b: Int64\n    let c: Int64\n\
         init(a: Int64, b: Int64, c: Int64) { this.a = a; this.b = b; this.c = c }\n}\n\
         main() { println(S(1, 2, 3)) }\n";
    assert!(
        crate::pipeline::parse_source_ast(dup).is_err(),
        "重复应用 @DeriveOrder 应被拒绝"
    );
}

// ─── 泛型模板体 `x is C<T>` 的单态化代换 ─────────────────────────────────

#[test]
fn w113a_generic_body_is_type_substituted() {
    // 解析 + 单态化后，`isC<Int64>` 体内 `x is C<T>` 的 target_ty 应已代换为
    // `C<Int64>`（带具体类型实参），而非保留 TypeParam T。
    let src = "class C<T> { C(let v: T) {} }\n\
         func isC<T>(x: Any): Bool { x is C<T> }\n\
         main() { let c = C<Int64>(1)\n let x: Any = c\n println(isC<Int64>(x)) }\n";
    let mut program = crate::pipeline::parse_source_ast(src).expect("parse ok");
    crate::monomorph::monomorphize_program(&mut program);

    // 收集所有 IsType 目标的类型实参。
    let mut found: Vec<crate::ast::Type> = Vec::new();
    for f in &program.functions {
        super::walk_stmts(&f.body, &mut |e| {
            if let crate::ast::Expr::IsType { target_ty, .. } = e {
                found.push(target_ty.clone());
            }
        });
    }
    assert!(
        found.iter().any(|t| matches!(
            t,
            crate::ast::Type::Struct(name, args)
                if name == "C" && args == &vec![crate::ast::Type::Int64]
        )),
        "单态化后 `x is C<T>` 应代换为 `C<Int64>`，实际: {:?}",
        found
    );
}
