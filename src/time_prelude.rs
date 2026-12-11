//! w241a：std.time（DateTime / TimeZone / DateTimeFormat / Duration /
//! MonoTime / Month / DayOfWeek 及时间异常）的注入式实现。
//!
//! 语言层无法直接以 Rust 实现 std.time 的日历/时区/格式化语义（这些行为
//! 发生在运行期，且需与 cjc 逐一对照），这里把一份纯仓颉实现注入到使用该
//! 包的程序 AST 中：程序里对 DateTime/TimeZone 等的构造与方法调用就会解析
//! 到这些注入的普通类型，由既有类/方法代码生成路径编译执行。
//!
//! 语义依据官方 stdlib 源码（cangjie_runtime/stdlib/libs/std/time 与
//! std/core/duration.cj）与 cjc 实测。

/// 注入源码（仓颉）。与 `time_prelude.cj` 同源，编译期解析后展开到用户程序。
pub const TIME_PRELUDE: &str = include_str!("time_prelude.cj");

/// 若程序使用 std.time 且未自定义同名类型，把实现注入 `prog`。
pub fn install(prog: &mut crate::ast::Program) {
    // 仅对「可执行/测试入口所在文件」注入：带 package 声明且无 main、无 @Test 的
    // 依赖包文件（如 conformance 的 `package time` 辅助文件）若也注入，会把
    // Duration 等注入类型记到该包名下，合并后主包裸用 Duration 被判「未导入的
    // 跨包名字」，且重复注入的多文件产物会错乱。
    let is_entry = prog.package_name.is_none()
        || prog.functions.iter().any(|f| f.name == "main")
        || !prog.attr_meta.test_classes.is_empty()
        || !prog.attr_meta.test_functions.is_empty();
    if !is_entry {
        return;
    }
    let mut declared: std::collections::HashSet<String> = std::collections::HashSet::new();
    for c in &prog.classes {
        declared.insert(c.name.clone());
    }
    for s in &prog.structs {
        declared.insert(s.name.clone());
    }
    for e in &prog.enums {
        declared.insert(e.name.clone());
    }
    for (n, _) in &prog.type_aliases {
        declared.insert(n.clone());
    }
    for name in [
        "DateTime",
        "TimeZone",
        "DateTimeFormat",
        "Duration",
        "MonoTime",
        "Month",
        "DayOfWeek",
        "TimeParseException",
        "InvalidDataException",
    ] {
        if declared.contains(name) {
            return;
        }
    }
    let src = TIME_PRELUDE;
    let toks: Vec<_> = match crate::lexer::Lexer::new(src).collect::<Result<Vec<_>, _>>() {
        Ok(t) => t,
        Err(_) => return,
    };
    let mut p = crate::parser::Parser::new(toks).with_source(src);
    let pre = match p.parse_program() {
        Ok(x) => x,
        Err(_) => return,
    };
    // 注入类型视作在用户程序之前声明：类声明序整体后移，注入类占前段。
    // 这样「static 初始化器不得读取声明在其后的类型静态成员（6.1.2.2）」
    // 不会因注入类型在向量尾部而误报（如 `static let f = spawn { sleep(Duration.Zero) }`）。
    // 注入类的声明序独占 0..n-1；用户声明整体后移 n（用户原有相对序不变），
    // 保证「用户静态初始化器读取注入类型静态成员」不被判为读取更后的声明。
    let offset = pre.classes.len() + 1;
    for c in prog.classes.iter_mut() {
        c.decl_order += offset;
    }
    for s in prog.structs.iter_mut() {
        s.decl_order += offset;
    }
    let mut seq = 0usize;
    let mut classes = pre.classes;
    for c in classes.iter_mut() {
        c.decl_order = seq;
        seq += 1;
    }
    // 置于向量前段（静态初始化顺序检查按类下标比较）。
    prog.classes.splice(0..0, classes);
    prog.enums.splice(0..0, pre.enums);
    prog.functions.splice(0..0, pre.functions);
    prog.extends.extend(pre.extends);
}
