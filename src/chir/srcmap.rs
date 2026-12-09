//! w60a：源码位置旁路表 —— parser 记录「函数 → 顶层语句起始行」，lowering
//! 读取以在异常抛出点设置运行期 `__exc_line` 全局槽，供未捕获异常栈打印
//! cjc 风格的文件名与行号。
//!
//! 采用 thread_local 旁路表而非给 AST 节点加字段：AST 构造点极多（Expr::Binary
//! 181 处、Stmt::Expr 337 处、Function 结构 152 处），加字段会波及 parser/sema/
//! optimizer/monomorph/chir 全部构造处。旁路表在同一线程内 parse 与 lower 顺序
//! 执行，零侵入且足够覆盖。

use std::cell::RefCell;
use std::collections::HashMap;

thread_local! {
    /// 函数名 → 顶层语句起始行（与 `Function.body` 下标一一对应）。
    static STMT_LINES: RefCell<HashMap<String, Vec<usize>>> = RefCell::new(HashMap::new());
    /// 当前编译源文件路径（cjc 栈帧格式中的绝对/相对路径）。
    static SOURCE_PATH: RefCell<String> = RefCell::new(String::new());
}

/// 清空旁路表（每次 parse 程序前调用，避免同线程多次编译的陈旧条目串扰）。
pub fn clear() {
    STMT_LINES.with(|m| m.borrow_mut().clear());
}

/// 记录某函数顶层语句的起始行列表。
pub fn record_function_lines(name: &str, lines: Vec<usize>) {
    STMT_LINES.with(|m| {
        m.borrow_mut().insert(name.to_string(), lines);
    });
}

/// 取某函数顶层语句的起始行列表。
pub fn function_lines(name: &str) -> Option<Vec<usize>> {
    STMT_LINES.with(|m| m.borrow().get(name).cloned())
}

/// 设置当前编译源文件路径。
pub fn set_source_path(path: &str) {
    SOURCE_PATH.with(|p| *p.borrow_mut() = path.to_string());
}

/// 取当前编译源文件路径（未设置时为空串）。
pub fn source_path() -> String {
    SOURCE_PATH.with(|p| p.borrow().clone())
}

thread_local! {
    /// 正在解析的源文件的基本文件名（`@sourceFile()` 的展开值）。
    static PARSE_FILE: RefCell<String> = RefCell::new(String::new());
}

/// 设置正在解析的源文件名。
pub fn set_parse_file(name: &str) {
    PARSE_FILE.with(|p| *p.borrow_mut() = name.to_string());
}

/// 取正在解析的源文件名（未设置时为空串）。
pub fn parse_file_name() -> String {
    PARSE_FILE.with(|p| p.borrow().clone())
}

/// 在作用域内把正在解析的源文件名设为 `name`，离开作用域时恢复原值。
pub struct ParseFileGuard(String);

impl ParseFileGuard {
    pub fn new(name: &str) -> Self {
        let prev = parse_file_name();
        set_parse_file(name);
        Self(prev)
    }
}

impl Drop for ParseFileGuard {
    fn drop(&mut self) {
        set_parse_file(&self.0);
    }
}

/// 路径的基本文件名（cjc 的 `@sourceFile()` 取基本文件名：`cjc sub/a.cj` 得 `a.cj`）。
pub fn base_file_name(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_srcmap_record_and_lookup() {
        clear();
        record_function_lines("main", vec![3, 4, 5]);
        assert_eq!(function_lines("main"), Some(vec![3, 4, 5]));
        assert_eq!(function_lines("nope"), None);
        clear();
        assert_eq!(function_lines("main"), None);
    }

    #[test]
    fn test_srcmap_source_path() {
        set_source_path("/tmp/foo.cj");
        assert_eq!(source_path(), "/tmp/foo.cj");
        set_source_path("");
        assert_eq!(source_path(), "");
    }
}

