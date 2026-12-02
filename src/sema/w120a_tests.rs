//! w120a 回归测试：parser/sema followups（cjc 1.0.5 实测）。
//!
//! - 括号化 λ 直接调用（`({ λ })()`）cjc 视为非直接调用，捕获可变变量拒收；
//! - 接口默认下标运算符沿接口链（含父接口）决议；
//! - 用户 enum 未实现 ToString 时 print 族拒收；
//! - 整型常量转换/字面量推断的编译期溢出检查。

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
fn w120a_paren_lambda_mutable_capture_rejected() {
    // 括号化直接调用：cjc 视为非直接调用。
    let paren = "main() {\n\
         var x = 1\n\
         ({ => x = 2 })()\n\
         println(x)\n\
         }\n";
    let errs = messages(&parse(paren));
    assert!(
        has(
            &errs,
            "lambda capturing mutable variables needs to be called directly"
        ),
        "括号化 λ 捕获可变变量应拒收: {:?}",
        errs
    );

    // 无捕获的括号化立即调用合法。
    let no_cap = "main() {\n\
         let y = ({ => 42 })()\n\
         println(y)\n\
         }\n";
    let errs = messages(&parse(no_cap));
    assert!(
        !has(&errs, "lambda capturing mutable variables"),
        "无捕获括号化 λ 直接调用应合法: {:?}",
        errs
    );

    // 裸 λ 直接调用（写外层可变）合法。
    let bare = "main() {\n\
         var x = 1\n\
         { => x = 2 }()\n\
         println(x)\n\
         }\n";
    let errs = messages(&parse(bare));
    assert!(
        !has(&errs, "lambda capturing mutable variables"),
        "裸 λ 直接调用写可变变量应合法: {:?}",
        errs
    );
}

#[test]
fn w120a_lambda_write_only_capture_rejected() {
    // 写只用外层可变变量同样构成捕获（cjc 实测同报 needs to be called directly）。
    let src = "main() {\n\
         var x = 1\n\
         let f = { => x = 2 }\n\
         f()\n\
         println(x)\n\
         }\n";
    let errs = messages(&parse(src));
    assert!(
        has(
            &errs,
            "lambda capturing mutable variables needs to be called directly"
        ),
        "写捕获可变变量的 λ 赋给变量应拒收: {:?}",
        errs
    );
}

#[test]
fn w120a_interface_default_index_operator_resolution() {
    // setter-only 默认实现 → 读取拒收。
    let set_only = "interface I {\n\
         operator func [](i: Int64, value!: Int64): Unit {}\n\
         }\n\
         class C <: I {}\n\
         main() {\n\
         let c = C()\n\
         println(c[5])\n\
         }\n";
    let errs = messages(&parse(set_only));
    assert!(
        has(&errs, "invalid subscript operator []"),
        "接口默认 setter-only 读取应拒收: {:?}",
        errs
    );

    // getter-only 默认实现 → 写入拒收。
    let get_only = "interface I {\n\
         operator func [](i: Int64): Int64 { return i + 10 }\n\
         }\n\
         class C <: I {}\n\
         main() {\n\
         let c = C()\n\
         c[5] = 7\n\
         println(c[5])\n\
         }\n";
    let errs = messages(&parse(get_only));
    assert!(
        has(&errs, "未定义 set 形态"),
        "接口默认 getter-only 写入应拒收: {:?}",
        errs
    );

    // getter 默认实现 + 父接口继承 → 读取合法。
    let inherited = "interface I {\n\
         operator func [](i: Int64): Int64 { return i + 10 }\n\
         }\n\
         interface J <: I {}\n\
         class C <: J {}\n\
         main() {\n\
         let c = C()\n\
         println(c[5])\n\
         }\n";
    let errs = messages(&parse(inherited));
    assert!(
        !has(&errs, "invalid subscript operator []"),
        "父接口默认 getter 读取应合法: {:?}",
        errs
    );
}

#[test]
fn w120a_enum_print_requires_tostring() {
    let plain = "enum E { A | B }\n\
         main() {\n\
         println(E.A)\n\
         }\n";
    let errs = messages(&parse(plain));
    assert!(
        has(&errs, "未实现 ToString"),
        "无 ToString 的 enum 打印应拒收: {:?}",
        errs
    );

    let derived = "import std.deriving.*\n\
         @Derive[ToString]\n\
         enum E { A | B }\n\
         main() {\n\
         println(E.A)\n\
         }\n";
    let errs = messages(&parse(derived));
    assert!(
        !has(&errs, "未实现 ToString"),
        "@Derive[ToString] 的 enum 打印应合法: {:?}",
        errs
    );

    let manual = "enum E <: ToString { A | B\n\
         public func toString(): String { return \"custom\" }\n\
         }\n\
         main() {\n\
         println(E.A)\n\
         }\n";
    let errs = messages(&parse(manual));
    assert!(
        !has(&errs, "未实现 ToString"),
        "实现 ToString 接口的 enum 打印应合法: {:?}",
        errs
    );
}

#[test]
fn w120a_const_int_conversion_overflow() {
    // 无符号常量变量 → Int64 溢出。
    let from_var = "main() {\n\
         let u: UInt64 = 0xFFFFFFFFFFFFFFFF\n\
         let i: Int64 = Int64(u)\n\
         println(i)\n\
         }\n";
    let errs = messages(&parse(from_var));
    assert!(
        has(&errs, "would overflow"),
        "UInt64 常量转 Int64 溢出应编译期拒收: {:?}",
        errs
    );

    // 范围内转换合法。
    let in_range = "main() {\n\
         let u: UInt64 = 5\n\
         let i: Int64 = Int64(u)\n\
         println(i)\n\
         }\n";
    let errs = messages(&parse(in_range));
    assert!(
        !has(&errs, "would overflow"),
        "范围内 UInt64→Int64 应合法: {:?}",
        errs
    );

    // 非 UInt64：Int32(3000000000) 同样溢出。
    let int32 = "main() {\n\
         let x: Int32 = Int32(3000000000)\n\
         println(x)\n\
         }\n";
    let errs = messages(&parse(int32));
    assert!(
        has(&errs, "would overflow"),
        "Int32 常量溢出应编译期拒收: {:?}",
        errs
    );

    // 重新赋值后的变量常量值失效，不报转换溢出（cjc 实测接受）。
    let reassigned = "main() {\n\
         var u: UInt64 = 0xFFFFFFFFFFFFFFFF\n\
         u = 1\n\
         let x: Int64 = Int64(u)\n\
         println(x)\n\
         }\n";
    let errs = messages(&parse(reassigned));
    assert!(
        !has(&errs, "would overflow"),
        "重新赋值后的变量不应触发常量溢出: {:?}",
        errs
    );

    // 无后缀超大十六进制字面量在转换实参位置按 Int64 推断越界。
    let literal = "main() {\n\
         let x: Int64 = Int64(0xFFFFFFFFFFFFFFFF)\n\
         println(x)\n\
         }\n";
    let errs = messages(&parse(literal));
    assert!(
        has(&errs, "超出 Int64 可表示范围"),
        "无后缀超大十六进制字面量应报 Int64 越界: {:?}",
        errs
    );
}
