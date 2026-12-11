//! w236a：std.regex（Regex / Matcher / MatchData / RegexOption）的注入式实现。
//!
//! 语言层无法直接以 Rust 实现 ``std.regex`` 的匹配语义（匹配发生在运行期，
//! 且需与 PCRE2 口径一致），这里把一份纯仓颉实现（字节级回溯 VM）在解析后
//! 注入到使用该包的程序 AST 中：程序里对 Regex/Matcher 的构造与方法调用
//! 就会解析到这些注入的普通类，由既有类/方法代码生成路径编译执行。
//!
//! 语义依据官方 stdlib 源码（cangjie_runtime/stdlib/libs/std/regex）与 cjc
//! 实测：find/findAll/fullMatch/matchStart/allCount/replace/replaceAll/split/
//! setRegion/region/resetRegion/resetString，以及 RegexOption 的
//! ignoreCase/multiLine/toString。

/// 注入源码（仓颉）。与 `regex_prelude.cj` 同源，编译期解析后展开到用户程序。
pub const REGEX_PRELUDE: &str = include_str!("regex_prelude.cj");

/// 若程序使用 std.regex 且未自定义同名类型，把实现注入 `prog`。
pub fn install(prog: &mut crate::ast::Program) {
    let mut declared: std::collections::HashSet<String> = std::collections::HashSet::new();
    for c in &prog.classes {
        declared.insert(c.name.clone());
    }
    for s in &prog.structs {
        declared.insert(s.name.clone());
    }
    for (n, _) in &prog.type_aliases {
        declared.insert(n.clone());
    }
    for name in ["Regex", "Matcher", "MatchData", "RegexOption", "Position", "RegexException"] {
        if declared.contains(name) {
            return;
        }
    }
    let src = REGEX_PRELUDE;
    let toks: Vec<_> = match crate::lexer::Lexer::new(src).collect::<Result<Vec<_>, _>>() {
        Ok(t) => t,
        Err(_) => return,
    };
    let mut p = crate::parser::Parser::new(toks).with_source(src);
    let pre = match p.parse_program() {
        Ok(x) => x,
        Err(_) => return,
    };
    prog.classes.extend(pre.classes);
    prog.functions.extend(pre.functions);
}
