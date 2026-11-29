//! w82c 回归测试：跨文件类型解析 (a)、组合运算符 `~>` 类型检查 (b)、
//! 多重赋值元素类型检查 (c)。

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

/// (a) 合并编译时，lambda 形参的类型名应能解析到另一文件里定义的类型；
/// 单独校验该文件则因 `A` 未声明而误报。
#[test]
fn w82c_a_cross_file_type_resolves() {
    let types = parse("class A {}\n");
    let main = parse("main() {\n    let f = { x : A => x }\n    return 0\n}\n");

    let alone = messages(&main)
        .into_iter()
        .any(|m| m.contains("使用了未声明的类型参数 'A'"));
    assert!(alone, "单文件校验应因 A 未声明而误报（验证测试前提）");

    let merged = crate::pipeline::merge_programs(vec![types, main]);
    assert!(
        messages(&merged).is_empty(),
        "合并后 A 可见，不应再报未声明类型参数: {:?}",
        messages(&merged)
    );
}

/// (b) 组合运算符：左操作数返回类型须可赋给右操作数形参类型。
#[test]
fn w82c_b_composition_return_must_match_param() {
    // Int64 返回 → String 形参：不兼容 → 拒绝。
    let bad = parse(
        "class Inc { operator func ()(x : Int64): Int64 { x + 1 } }\n\
         class Bad { operator func ()(x : String): Int64 { 1 } }\n\
         main() { let i = Inc()\n let b = Bad()\n let h = i ~> b\n return 0 }\n",
    );
    let errs = messages(&bad);
    assert!(
        errs.iter().any(|m| m.contains("无效的二元运算符 '~>'")),
        "组合类型不匹配应被拒绝: {:?}",
        errs
    );

    // Int64 → Int64：兼容 → 放行。
    let ok = parse(
        "class Inc { operator func ()(x : Int64): Int64 { x + 1 } }\n\
         class Dbl { operator func ()(x : Int64): Int64 { x * 2 } }\n\
         main() { let i = Inc()\n let d = Dbl()\n let h = i ~> d\n return 0 }\n",
    );
    assert!(
        messages(&ok).is_empty(),
        "兼容的组合不应被拒绝: {:?}",
        messages(&ok)
    );
}

/// (c) 多重赋值：右值元组各元素类型须可赋给左值对应位置的声明类型。
#[test]
fn w82c_c_multi_assign_elements_checked() {
    let bad = parse(
        "main() {\n    var v : UInt8 = 0\n    (v, _) = (1i8, 1)\n    return 0\n}\n",
    );
    let errs = messages(&bad);
    assert!(
        errs.iter().any(|m| m.contains("多元赋值类型不匹配")),
        "Int8 赋给 UInt8 应被拒绝: {:?}",
        errs
    );

    let ok = parse(
        "main() {\n    var v : UInt8 = 0\n    (v, _) = (1u8, 1)\n    return 0\n}\n",
    );
    assert!(
        messages(&ok).is_empty(),
        "类型一致的多重赋值不应被拒绝: {:?}",
        messages(&ok)
    );
}
