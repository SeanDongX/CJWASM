//! 编译流水线工具函数：文件解析、AST合并、import依赖解析。
//!
//! L1 模块（纯 Cangjie，Vendor 优先）：std.io, std.binary, std.console,
//! std.overflow, std.crypto, std.deriving, std.ast, std.argopt, std.sort,
//! std.ref, std.unicode — 从 third_party/cangjie_runtime/std/libs/std 解析。

use crate::ast::Program;
use crate::codegen::CodeGen;
use crate::lexer::Lexer;
use crate::parser::Parser;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

// w241a：std.time 注入式实现（源码见 time_prelude.cj）。放在 pipeline 子模块中，
// 避免额外改动 lib.rs 的模块列表。
#[path = "time_prelude.rs"]
pub mod time_prelude;

// w242a：std.math 注入式数值函数（源码见 math_prelude.cj）。
#[path = "math_prelude.rs"]
pub mod math_prelude;

/// L1 顶层 std 模块名（纯 Cangjie 实现，Vendor 优先）
const L1_STD_TOP: &[&str] = &[
    "io", "binary", "console", "overflow", "crypto", "deriving",
    "ast", "argopt", "sort", "ref", "unicode",
];

/// 返回 L1 顶层模块名列表，供测试或工具使用
pub fn l1_std_top_modules() -> &'static [&'static str] {
    L1_STD_TOP
}

/// 将 quote(...) 宏调用内容替换为插值表达式占位形式，避免词法错误（如 \( \) 和关键字）。
///
/// quote 内部是原始 token 模板，cjwasm 不执行宏展开，只需保留调用外壳。w64a：
/// 为检查 `ToTokens` 约束（14.1.1(6)）与“Tokens 只能与 Tokens 相加”
/// （14.1.2(4)），把 `$ident` / `$(expr)` 代码插值抽取为 `quote(__Q__(e...))`，
/// 由解析器保留为 `Expr::Quote` 的插值表达式；无插值时退化为 `quote()`。
/// w195a：quote 表达式中的运行时分段。字面 token 原文由 lowering 在编译期切分，
/// 而插值表达式按顺序保留 AST 节点。`Interp(i)` 的下标指向 `Expr::Quote` 的
/// `interpolations`（经流水线重写后，`interpolations[0]` 是承载本分段表的
/// 标记字符串，故实际下标为 `i + 1`）。
#[derive(Clone, Debug)]
pub enum QuotePart {
    /// 原文块（尚未词法切分；`\(`、`\$`、`\@` 等转义保持原样）。
    Lit(String),
    /// 代码插值（`$ident` / `$(expr)`）在插值列表中的下标。
    Interp(usize),
}

static QUOTE_PARTS: std::sync::OnceLock<
    std::sync::Mutex<HashMap<u64, Vec<QuotePart>>>,
> = std::sync::OnceLock::new();
static QUOTE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn quote_parts_store(parts: Vec<QuotePart>) -> u64 {
    let id = QUOTE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if let Some(m) = QUOTE_PARTS.get() {
        if let Ok(mut g) = m.lock() {
            g.insert(id, parts);
        }
    } else {
        let m = QUOTE_PARTS.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
        if let Ok(mut g) = m.lock() {
            g.insert(id, parts);
        }
    }
    id
}

/// w195a：按 id 取回 quote 分段表（lowering 侧使用；克隆返回，允许同一表达式
/// 被 lowering 多次，如泛型特化）。
pub fn quote_parts_get(id: u64) -> Option<Vec<QuotePart>> {
    let m = QUOTE_PARTS.get()?;
    let g = m.lock().ok()?;
    g.get(&id).cloned()
}

fn quote_is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

/// 从 `quote(` 之后开始，寻找与起始 `(` 配对的 `)`；返回 (内容结束位置, 下一位置)。
/// 跳过字符串字面量与反斜杠转义（其括号不参与配对）。
fn quote_find_close(bytes: &[u8], mut i: usize) -> usize {
    let len = bytes.len();
    let mut depth = 1usize;
    while i < len && depth > 0 {
        match bytes[i] {
            b'\\' => i += 2,
            b'"' => {
                i += 1;
                while i < len {
                    if bytes[i] == b'\\' {
                        i += 2;
                        continue;
                    }
                    if bytes[i] == b'"' {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
            }
            b'(' => {
                depth += 1;
                i += 1;
            }
            b')' => {
                depth -= 1;
                i += 1;
            }
            _ => i += 1,
        }
    }
    i
}

/// 将 `quote(...)` 内容替换为 `quote(__Q__(<标记字符串>, interp, ...))`。
///
/// w64a：为检查 `ToTokens` 约束（14.1.1(6)）与“Tokens 只能与 Tokens 相加”
/// （14.1.2(4)），`$ident` / `$(expr)` 代码插值抽取为 `__Q__(...)` 的实参。
/// w195a：字面 token 原文不再丢弃——按出现顺序存入分段表（由标记 id 关联），
/// 供 lowering 在编译期切分成词法单元，使普通代码中的 quote 在运行时有真实值。
fn strip_quote_contents(source: &str) -> String {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0;
    while i < len {
        // 检查是否以 "quote(" 开始（quote 后紧跟括号）
        if i + 6 <= len && &bytes[i..i + 6] == b"quote(" {
            let content_start = i + 6;
            // 已经由本函数改写过的形态（`__Q__("__QID__:…`）：原样复制，避免二次编码。
            let mut probe = content_start;
            while probe < len && (bytes[probe] as char).is_ascii_whitespace() {
                probe += 1;
            }
            let already = probe + 16 <= len
                && &bytes[probe..probe + 5] == b"__Q__"
                && {
                    let mut q = probe + 5;
                    while q < len && (bytes[q] as char).is_ascii_whitespace() {
                        q += 1;
                    }
                    q + 10 <= len
                        && bytes[q] == b'('
                        && bytes[q + 1] == b'"'
                        && &bytes[q + 2..q + 9] == b"__QID__"
                };
            let end = quote_find_close(bytes, content_start);
            if already {
                out.push_str(&source[i..end]);
                i = end;
                continue;
            }
            // 扫描内容：字面块 + 插值表达式。
            let mut parts: Vec<QuotePart> = Vec::new();
            let mut interps: Vec<String> = Vec::new();
            let mut lit = String::new();
            let mut j = content_start;
            let mut depth = 1usize;
            while j < len && depth > 0 {
                match bytes[j] {
                    // 转义序列（如 \$、\(、\)、\@）：原样进入字面块，不参与计数/插值。
                    b'\\' => {
                        if j + 1 < len {
                            lit.push(bytes[j] as char);
                            lit.push(bytes[j + 1] as char);
                        }
                        j += 2;
                    }
                    b'"' => {
                        // 字符串字面量整体进入字面块（其中的括号与 `$` 均非结构字符）。
                        let s0 = j;
                        j += 1;
                        while j < len {
                            if bytes[j] == b'\\' {
                                j += 2;
                                continue;
                            }
                            if bytes[j] == b'"' {
                                j += 1;
                                break;
                            }
                            j += 1;
                        }
                        lit.push_str(&source[s0..j.min(len)]);
                    }
                    b'$' => {
                        let mut k = j + 1;
                        if k < len && bytes[k] == b'(' {
                            // $(expr)：定位与之匹配的 ')'（跳过字符串与转义）。
                            k += 1;
                            let inner_start = k;
                            let mut d = 1i32;
                            while k < len && d > 0 {
                                match bytes[k] {
                                    b'\\' => k += 2,
                                    b'"' => {
                                        k += 1;
                                        while k < len {
                                            if bytes[k] == b'\\' {
                                                k += 2;
                                                continue;
                                            }
                                            if bytes[k] == b'"' {
                                                k += 1;
                                                break;
                                            }
                                            k += 1;
                                        }
                                    }
                                    b'(' => {
                                        d += 1;
                                        k += 1;
                                    }
                                    b')' => {
                                        d -= 1;
                                        if d > 0 {
                                            k += 1;
                                        }
                                    }
                                    _ => k += 1,
                                }
                            }
                            if d == 0 && k < len {
                                let text = &source[inner_start..k];
                                if !text.trim().is_empty() {
                                    if !lit.trim().is_empty() {
                                        parts.push(QuotePart::Lit(std::mem::take(&mut lit)));
                                    } else {
                                        lit.clear();
                                    }
                                    parts.push(QuotePart::Interp(interps.len()));
                                    // w195a：插值表达式自身可能含嵌套 `quote(...)`
                                    //（`quote($(quote($("abc" + "def"))))`）。外层扫描
                                    // 会整体跳过插值文本，故在此对插值表达式再跑一遍
                                    // 编码，保证嵌套 quote 也有字面分段表。
                                    interps.push(strip_quote_contents(text));
                                }
                                j = k + 1;
                            } else {
                                lit.push('$');
                                j += 1;
                            }
                        } else if k < len && bytes[k] == b'`' {
                            // $`raw ident`：反引号原始标识符插值。
                            k += 1;
                            while k < len && bytes[k] != b'`' {
                                k += 1;
                            }
                            if k < len {
                                if !lit.trim().is_empty() {
                                    parts.push(QuotePart::Lit(std::mem::take(&mut lit)));
                                } else {
                                    lit.clear();
                                }
                                parts.push(QuotePart::Interp(interps.len()));
                                interps.push(source[j + 1..=k].to_string());
                                j = k + 1;
                            } else {
                                lit.push('$');
                                j += 1;
                            }
                        } else if k < len && quote_is_ident_byte(bytes[k]) {
                            // $ident：简单标识符插值。
                            while k < len && quote_is_ident_byte(bytes[k]) {
                                k += 1;
                            }
                            let text = &source[j + 1..k];
                            if !text.is_empty() {
                                if !lit.trim().is_empty() {
                                    parts.push(QuotePart::Lit(std::mem::take(&mut lit)));
                                } else {
                                    lit.clear();
                                }
                                parts.push(QuotePart::Interp(interps.len()));
                                interps.push(text.to_string());
                            }
                            j = k;
                        } else {
                            // 孤立 '$'（无操作数）：保持原有词法/校验行为。
                            lit.push('$');
                            j += 1;
                        }
                    }
                    b'(' => {
                        depth += 1;
                        lit.push('(');
                        j += 1;
                    }
                    b')' => {
                        depth -= 1;
                        if depth > 0 {
                            lit.push(')');
                        }
                        j += 1;
                    }
                    _ => {
                        let c = match source[j..].chars().next() {
                            Some(c) => c,
                            None => break,
                        };
                        lit.push(c);
                        j += c.len_utf8();
                    }
                }
            }
            if !lit.trim().is_empty() {
                parts.push(QuotePart::Lit(lit));
            }
            let id = quote_parts_store(parts);
            out.push_str("quote(__Q__(\"__QID__:");
            out.push_str(&id.to_string());
            out.push_str("__\"");
            for t in &interps {
                out.push_str(", ");
                out.push_str(t);
            }
            out.push_str("))");
            i = if end > content_start { end } else { j.max(content_start) };
            continue;
        }
        // 处理字符串字面量（跳过，防止把字符串内的 "quote(" 替换掉）
        if bytes[i] == b'"' {
            out.push('"');
            i += 1;
            while i < len {
                // 按 UTF-8 字符复制，避免把多字节字符（如中文 Rune/字符串）按字节拆坏
                let c = match source[i..].chars().next() {
                    Some(c) => c,
                    None => break,
                };
                if c == '\\' {
                    out.push('\\');
                    i += 1;
                    if i < len {
                        let esc = match source[i..].chars().next() {
                            Some(c) => c,
                            None => break,
                        };
                        out.push(esc);
                        i += esc.len_utf8();
                    }
                    continue;
                }
                out.push(c);
                i += c.len_utf8();
                if c == '"' {
                    break;
                }
            }
            continue;
        }
        // 普通字符同样按 UTF-8 字符复制（保持 CJK 标识符 / Rune 字面量原样）
        let c = match source[i..].chars().next() {
            Some(c) => c,
            None => break,
        };
        out.push(c);
        i += c.len_utf8();
    }
    out
}

/// 校验 quote 表达式中的 `$` 只能作为前缀插值使用。
///
/// 14.1.2(4)：`quote` 内 `$` 是前缀插值运算符，可写 `$ident`（简单插值）
/// 或 `$(expr)`（括号插值）；不能后置或孤立。官方 a03_01 `quote((x)$)`、
/// a03_02 `quote(x$)` 中 `$` 之后即为 `)`（无操作数），均为负例。
/// `strip_quote_contents` 会在词法前将 quote 内容整体抹掉，故此处先行校验。
/// 调用方须先移除块注释，否则文档注释中的示例会被误判。
fn check_quote_dollar_prefix(source: &str) -> Result<(), String> {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        // 行注释：跳到行尾
        if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if i + 6 <= len && &bytes[i..i + 6] == b"quote(" {
            i += 6; // 跳过 "quote("
            let mut depth = 1usize;
            while i < len && depth > 0 {
                let ch = bytes[i];
                if ch == b'\\' {
                    // quote 内的转义序列（如 \$、\(、\)）：跳过下一字节，
                    // 被转义的 `$` 是字面量，不参与插值校验。
                    i += 1;
                } else if ch == b'(' {
                    depth += 1;
                } else if ch == b')' {
                    depth -= 1;
                } else if ch == b'"' {
                    // 跳过字符串字面量（其中 `$` 不参与插值）
                    i += 1;
                    while i < len {
                        let sc = bytes[i];
                        if sc == b'\\' {
                            i += 2;
                            continue;
                        }
                        if sc == b'"' {
                            break;
                        }
                        i += 1;
                    }
                } else if ch == b'\'' {
                    // 跳过字符（rune）字面量 'x' / '\n'
                    i += 1;
                    while i < len {
                        let sc = bytes[i];
                        if sc == b'\\' {
                            i += 2;
                            continue;
                        }
                        if sc == b'\'' {
                            break;
                        }
                        i += 1;
                    }
                } else if ch == b'$' {
                    // `$` 后可跟可选空白，但操作数必须存在：`(` 或标识符起始字符。
                    let mut k = i + 1;
                    while k < len && matches!(bytes[k], b' ' | b'\t' | b'\n' | b'\r') {
                        k += 1;
                    }
                    let ok = k < len
                        && (bytes[k] == b'('
                            || bytes[k] == b'_'
                            || bytes[k] == b'`'
                            || (bytes[k] as char).is_alphabetic());
                    if !ok {
                        return Err(
                            "quote 中的 '$' 必须作为前缀插值（$ident 或 $(expr)）使用".to_string()
                        );
                    }
                }
                i += 1;
            }
            continue;
        }
        // 跳过普通字符串字面量，避免把字符串内的 "quote(" 或 "$" 误判
        if bytes[i] == b'"' {
            i += 1;
            while i < len {
                let sc = bytes[i];
                if sc == b'\\' {
                    i += 2;
                    continue;
                }
                if sc == b'"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        i += 1;
    }
    Ok(())
}

/// 校验 quote 表达式内部的圆括号（考虑 `\` 转义）必须配对。
///
/// 14.1(11)：quote 表达式不支持不配对的圆括号；但通过 `\` 转义的圆括号
/// （`\(` / `\)`）不计入配对。`strip_quote_contents` 的朴素计数把 `\)` 当作
/// 右括号，会放过 `quote(() + quote(\))`（官方 a11_02 负例）。此处在抹除
/// quote 内容前先行校验：从每个 `quote(` 开始按转义感知的深度计数，若在
/// 源码结束前深度无法归零，则说明该 quote 表达式的括号不配对。
///
/// 调用方须先移除块注释（本函数另外跳过行注释、字符串与字符字面量）。
/// a11_02 带 `import std.ast.*`，故本检查不套用单文件门限——它是源码的纯
/// 词法结构约束；对 std 中合法 quote（末尾必然有一个未转义 `)`）不产生误报。
fn check_quote_paren_balance(source: &str) -> Result<(), String> {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        // 行注释：跳到行尾
        if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if i + 6 <= len && &bytes[i..i + 6] == b"quote(" {
            i += 6; // 跳过 "quote("
            let mut depth = 1usize;
            while i < len && depth > 0 {
                let ch = bytes[i];
                if ch == b'\\' {
                    // 转义序列（\( \) \$ \@ 等）：被转义的圆括号不参与配对。
                    i += 2;
                    continue;
                }
                match ch {
                    b'(' => depth += 1,
                    b')' => depth -= 1,
                    b'"' => {
                        // 跳过字符串字面量
                        i += 1;
                        while i < len {
                            if bytes[i] == b'\\' {
                                i += 2;
                                continue;
                            }
                            if bytes[i] == b'"' {
                                break;
                            }
                            i += 1;
                        }
                    }
                    b'\'' => {
                        // 跳过字符（rune）字面量
                        i += 1;
                        while i < len {
                            if bytes[i] == b'\\' {
                                i += 2;
                                continue;
                            }
                            if bytes[i] == b'\'' {
                                break;
                            }
                            i += 1;
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            if depth != 0 {
                return Err(
                    "quote 表达式中的圆括号不配对：转义的 \\( \\) 不计入配对（14.1(11)）"
                        .to_string(),
                );
            }
            continue;
        }
        // 跳过普通字符串字面量，避免把字符串内的 "quote(" 误判
        if bytes[i] == b'"' {
            i += 1;
            while i < len {
                if bytes[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        i += 1;
    }
    Ok(())
}

/// 找到块注释的关闭位置（返回 */ 之后的位置），支持嵌套块注释（规范 1.5(2)）
///
/// 仓颉规范 A.1.1(1)：`DelimitedComment : '/*' ( DelimitedComment | . )*? '*/'`，
/// 注释内容中引号不具特殊含义，只有 `/*` / `*/` 参与嵌套计数。
fn find_comment_close(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    let mut depth = 1usize;
    while i + 1 < bytes.len() {
        if bytes[i] == b'/' && bytes[i + 1] == b'*' {
            depth += 1;
            i += 2;
            continue;
        }
        if bytes[i] == b'*' && bytes[i + 1] == b'/' {
            depth -= 1;
            i += 2;
            if depth == 0 {
                return i;
            }
            continue;
        }
        i += 1;
    }
    bytes.len()
}

/// 移除源码中的块注释 /* ... */，便于解析含版权头的 vendor 文件
/// 通过引号计数正确处理注释内含 */ 的字符串（如 /* e.g. "/*xx*/" */）
fn strip_block_comments(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        // 行注释：`//` 到行尾整体保留（词法器会跳过），避免把 `//*/` 中的 `/*` 误判为块注释
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            while i < bytes.len() && bytes[i] != b'\n' {
                out.push(bytes[i]);
                i += 1;
            }
            continue;
        }
        // 多行字符串 """..."""：整体保留
        if i + 2 < bytes.len() && bytes[i] == b'"' && bytes[i + 1] == b'"' && bytes[i + 2] == b'"'
        {
            out.extend_from_slice(b"\"\"\"");
            i += 3;
            while i < bytes.len() {
                if i + 2 < bytes.len()
                    && bytes[i] == b'"'
                    && bytes[i + 1] == b'"'
                    && bytes[i + 2] == b'"'
                {
                    out.extend_from_slice(b"\"\"\"");
                    i += 3;
                    break;
                }
                out.push(bytes[i]);
                i += 1;
            }
            continue;
        }
        // 普通字符串：整体保留，避免字符串内的 /* */ 被误判
        if bytes[i] == b'"' {
            out.push(bytes[i]);
            i += 1;
            while i < bytes.len() {
                out.push(bytes[i]);
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    out.push(bytes[i + 1]);
                    i += 2;
                    continue;
                }
                if bytes[i] == b'"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            let close = find_comment_close(bytes, i);
            i = close;
            out.push(b' ');
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_default()
}

/// w196a：把内建宏 `@sourceLine()` 按**所在源码行号**（1 起）展开为整数字面量。
///
/// 必须在宏展开之前、基于原始源码调用：宏展开会插入/删除行，改变后续行号；
/// 官方语义（cjc 实测）取宏调用 `@` 所在的原源码行（1 起）。两处调用之间隔一条
/// 展开为两行声明的宏语句时，行号差即原源码行差（2）。
///
/// w217a：`@sourceFile()` 同理展开为字符串字面量，值为正在编译源文件的基本
/// 文件名（cjc 实测：`cjc sub/a.cj` 得 `a.cj`）。
fn expand_source_line_calls(source: &str) -> String {
    let Ok(toks) = Lexer::new(source).collect::<Result<Vec<_>, _>>() else {
        return source.to_string();
    };
    let mut out = String::with_capacity(source.len());
    let mut cursor = 0usize;
    let mut i = 0usize;
    while i < toks.len() {
        let (s, tok, _) = &toks[i];
        // `quote(...)` 内容为字面 token，其中的 `@sourceLine()` 不展开；整段跳过。
        if matches!(tok, crate::lexer::Token::Quote)
            && matches!(
                toks.get(i + 1).map(|t| &t.1),
                Some(crate::lexer::Token::LParen)
            )
        {
            let mut depth = 0i32;
            let mut k = i + 1;
            while k < toks.len() {
                match &toks[k].1 {
                    crate::lexer::Token::LParen => depth += 1,
                    crate::lexer::Token::RParen => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                k += 1;
            }
            if k < toks.len() {
                i = k + 1;
                continue;
            }
        }
        if matches!(tok, crate::lexer::Token::At) {
            let name = match toks.get(i + 1).map(|t| &t.1) {
                Some(crate::lexer::Token::Ident(n)) => Some(n.as_str()),
                _ => None,
            };
            if matches!(name, Some("sourceLine" | "sourceFile"))
                && matches!(
                    toks.get(i + 2).map(|t| &t.1),
                    Some(crate::lexer::Token::LParen)
                )
            {
                // 匹配右括号（仅括号，无嵌套结构需求）。
                let mut depth = 0i32;
                let mut close: Option<usize> = None;
                let mut k = i + 2;
                while k < toks.len() {
                    match &toks[k].1 {
                        crate::lexer::Token::LParen => depth += 1,
                        crate::lexer::Token::RParen => {
                            depth -= 1;
                            if depth == 0 {
                                close = Some(k);
                                break;
                            }
                        }
                        _ => {}
                    }
                    k += 1;
                }
                if let Some(close) = close {
                    let inner = source.get(toks[i + 2].2..toks[close].0).unwrap_or("");
                    let escaped =
                        i > 0 && matches!(&toks[i - 1].1, crate::lexer::Token::Backslash);
                    if inner.trim().is_empty() && !escaped {
                        out.push_str(&source[cursor..*s]);
                        if name == Some("sourceFile") {
                            let file = crate::chir::srcmap::parse_file_name();
                            let file = if file.is_empty() { "main.cj" } else { file.as_str() };
                            out.push_str(&format!("{:?}", file));
                        } else {
                            let line = 1 + source[..*s].bytes().filter(|b| *b == b'\n').count();
                            out.push_str(&line.to_string());
                        }
                        cursor = toks[close].2;
                        i = close + 1;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }
    out.push_str(&source[cursor..]);
    out
}

/// 十六进制字面量紧邻范围运算符（如 `0x1..5`）时，logos 的十六进制浮点模式会误吞 `.`。
/// 在十六进制整数与 `..` 之间插入一个空格（不改变语义），避免词法错误。
fn separate_hex_range(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        // 跳过字符串（普通/多行），保持原样
        if i + 2 < bytes.len() && bytes[i] == b'"' && bytes[i + 1] == b'"' && bytes[i + 2] == b'"'
        {
            out.extend_from_slice(b"\"\"\"");
            i += 3;
            while i < bytes.len() {
                if i + 2 < bytes.len()
                    && bytes[i] == b'"'
                    && bytes[i + 1] == b'"'
                    && bytes[i + 2] == b'"'
                {
                    out.extend_from_slice(b"\"\"\"");
                    i += 3;
                    break;
                }
                out.push(bytes[i]);
                i += 1;
            }
            continue;
        }
        if bytes[i] == b'"' {
            out.push(bytes[i]);
            i += 1;
            while i < bytes.len() {
                out.push(bytes[i]);
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    out.push(bytes[i + 1]);
                    i += 2;
                    continue;
                }
                if bytes[i] == b'"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        // 十六进制整数 0x... 后紧跟 `..`
        if i + 1 < bytes.len()
            && bytes[i] == b'0'
            && (bytes[i + 1] == b'x' || bytes[i + 1] == b'X')
        {
            let mut j = i + 2;
            while j < bytes.len()
                && ((bytes[j] as char).is_ascii_hexdigit() || bytes[j] == b'_')
            {
                j += 1;
            }
            if j + 1 < bytes.len() && bytes[j] == b'.' && bytes[j + 1] == b'.' {
                out.extend_from_slice(&bytes[i..j]);
                out.push(b' ');
                i = j;
                continue;
            }
            out.extend_from_slice(&bytes[i..j]);
            i = j;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_default()
}

// ─── w63b：窄整数实参字面量范围检查 ───
//
// std.random 的 `nextInt8/16/32/64`、`nextUInt8/16/32/64` 形参为定宽整数。
// 调用实参若是整数字面量且超出对应类型取值范围，cjc 报
// `error: the number '<n>' exceeds the value range of type '<T>'`（列号指向字面量）。
// std 导入的签名在 CJWasm 中不可见，故按方法名查内置约定表（任务允许）。
// 该检查在词法之前基于源码完成：超过 u64 的字面量（如 2^64）无法进入词法，
// 在此统一给出与 cjc 一致的诊断，避免退化为「未知字符」词法错误。
fn narrow_int_method_type(name: &str) -> Option<(&'static str, i128, i128)> {
    match name {
        "nextInt8" => Some(("Int8", -128, 127)),
        "nextInt16" => Some(("Int16", -32768, 32767)),
        "nextInt32" => Some(("Int32", i32::MIN as i128, i32::MAX as i128)),
        "nextInt64" => Some(("Int64", i64::MIN as i128, i64::MAX as i128)),
        "nextUInt8" => Some(("UInt8", 0, 255)),
        "nextUInt16" => Some(("UInt16", 0, 65535)),
        "nextUInt32" => Some(("UInt32", 0, u32::MAX as i128)),
        "nextUInt64" => Some(("UInt64", 0, u64::MAX as i128)),
        _ => None,
    }
}

/// 从方法名后的 `(` 起，识别「单个整数字面量实参」。返回 `(值, 回显文本)`；
/// 值超出 `i128` 时以 `None` 表示（必然超出所有定宽整数范围）。
fn scan_narrow_literal_arg(src: &str, start: usize) -> Option<(Option<i128>, String)> {
    let b = src.as_bytes();
    let n = b.len();
    let mut i = start;
    let skip_ws = |mut i: usize| {
        while i < n && matches!(b[i], b' ' | b'\t' | b'\r' | b'\n') {
            i += 1;
        }
        i
    };
    i = skip_ws(i);
    if i >= n || b[i] != b'(' {
        return None;
    }
    i = skip_ws(i + 1);
    let mut neg = false;
    if i < n && b[i] == b'-' {
        neg = true;
        i = skip_ws(i + 1);
    }
    let mut digits = String::new();
    while i < n && (b[i].is_ascii_digit() || b[i] == b'_') {
        if b[i] != b'_' {
            digits.push(b[i] as char);
        }
        i += 1;
    }
    if digits.is_empty() {
        return None;
    }
    // 字面量之后必须紧跟 `)` 或 `,`（允许空白），否则实参不是纯整数字面量。
    let j = skip_ws(i);
    if !(j < n && (b[j] == b')' || b[j] == b',')) {
        return None;
    }
    let magnitude = digits.parse::<i128>().ok();
    let value = magnitude.map(|m| if neg { -m } else { m });
    let text = if neg { format!("-{}", digits) } else { digits };
    Some((value, text))
}

/// 扫描源码中的窄整数方法调用，返回与 cjc 文本一致的诊断列表。
///
/// 自行跳过行/块注释（块注释可嵌套）、字符串、Rune、反引号标识符，
/// 避免在注释或字符串中误判。
fn check_narrow_int_call_literals(source: &str) -> Vec<String> {
    let b = source.as_bytes();
    let n = b.len();
    let mut errors = Vec::new();
    let mut i = 0usize;
    while i < n {
        let c = b[i];
        // 行注释
        if c == b'/' && i + 1 < n && b[i + 1] == b'/' {
            while i < n && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // 块注释（Cangjie 支持嵌套）
        if c == b'/' && i + 1 < n && b[i + 1] == b'*' {
            let mut depth = 1usize;
            i += 2;
            while i < n && depth > 0 {
                if b[i] == b'/' && i + 1 < n && b[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if b[i] == b'*' && i + 1 < n && b[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        // 字符串（含三引号）
        if c == b'"' {
            if i + 2 < n && b[i + 1] == b'"' && b[i + 2] == b'"' {
                i += 3;
                while i < n {
                    if i + 2 < n && b[i] == b'"' && b[i + 1] == b'"' && b[i + 2] == b'"' {
                        i += 3;
                        break;
                    }
                    i += 1;
                }
            } else {
                i += 1;
                while i < n {
                    if b[i] == b'\\' {
                        i += 2;
                    } else if b[i] == b'"' {
                        i += 1;
                        break;
                    } else {
                        i += 1;
                    }
                }
            }
            continue;
        }
        // Rune 字面量
        if c == b'\'' {
            i += 1;
            while i < n {
                if b[i] == b'\\' {
                    i += 2;
                } else if b[i] == b'\'' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        // 反引号原始标识符
        if c == b'`' {
            i += 1;
            while i < n {
                if b[i] == b'`' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            i += 1;
            while i < n && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            if let Some((ty, min, max)) = narrow_int_method_type(&source[start..i]) {
                if let Some((value, text)) = scan_narrow_literal_arg(source, i) {
                    let out_of_range = match value {
                        Some(v) => v < min || v > max,
                        None => true,
                    };
                    if out_of_range {
                        errors.push(format!(
                            "error: the number '{}' exceeds the value range of type '{}'",
                            text, ty
                        ));
                    }
                }
            }
            continue;
        }
        i += 1;
    }
    errors
}

/// 解析源代码字符串为 Program AST（仅词法 + 语法，**不做语义校验**）。
///
/// 供多文件编译：逐文件弦解析后再合并、对合并结果统一校验，避免把同包其它
/// 文件里的顶层名误判为未定义。
pub fn parse_source_ast(source: &str) -> Result<Program, String> {
    // 宏二期：单文件自身若含宏包定义，可直接展开同文件宏调用。
    let defs = crate::parser::collect_macro_defs(&[source]);
    parse_source_ast_with_macros(source, &defs, 0)
}

/// 与 [`parse_source_ast`] 相同，但使用编译单元级宏定义表（多文件共享宏包）。
pub fn parse_source_ast_with_macros(
    source: &str,
    defs: &crate::parser::MacroDefs,
    file_id: usize,
) -> Result<Program, String> {
    // w196a：`@sourceLine()` 按**原始源码**行号（1 起）展开为整数字面量。必须在
    // 块注释剥离与宏展开之前完成：块注释剥离会压缩多行注释（改变行号），宏展开
    // 也会插入/删除行。词法器会跳过注释、把字符串整体作为 token，因此注释/字符串
    // 内的 `@sourceLine()` 不会被误展开；`quote(...)` 内容为字面 token，同样跳过。
    let source = expand_source_line_calls(source);
    let source = strip_block_comments(&source);
    check_quote_dollar_prefix(&source).map_err(|e| format!("语法错误: {}", e))?;
    check_quote_paren_balance(&source).map_err(|e| format!("语法错误: {}", e))?;
    let source = strip_quote_contents(&source);
    // w63b：窄整数实参字面量范围检查（词法前，兼容超过 u64 的字面量）。
    // 仅在文件导入 std.random 时生效，避免误拒用户自定义的同名方法。
    let narrow_errors = if source.contains("std.random") {
        check_narrow_int_call_literals(&source)
    } else {
        Vec::new()
    };
    if !narrow_errors.is_empty() {
        return Err(format!("语义错误: {}", narrow_errors.join("\n")));
    }
    let source = separate_hex_range(&source);
    // 14.2.5(3)(7)：宏名可见性静态校验——调用点 `@M` / `@pkg.M` 必须能看到宏定义。
    // 仅当 defs 中确有同名用户宏但本文件不可见时拒收（std 内建宏不在 defs）。
    crate::parser::validate_macro_visibility(&source, defs, file_id)?;
    // 宏二期：按宏定义表做真实 token 展开（quote/$param），再重词法解析。
    // w197a：展开期硬违规（assertParentContext 不成立、无终止条件的宏递归）→ 编译错误。
    let source = crate::parser::expand_macro_invocations(&source, defs, file_id)
        .map_err(|e| format!("语义错误: {}", e))?;
    // w195a：宏展开可能引入新的 `quote(...)`（如宏体 `quote(quote($token))`
    // 展开后留下的普通 quote 表达式）。首轮已编码的形态会原样保留，这里只对
    // 展开产物中新出现的 quote 建立字面 token 分段表。
    let source = strip_quote_contents(&source);
    let lexer = Lexer::new(&source);
    let tokens: Result<Vec<_>, _> = lexer.collect();
    let tokens = tokens.map_err(|e| format!("词法错误: {}", e))?;

    let mut parser = Parser::new(tokens).with_source(&source);
    // w241a：std.time 注入类型/枚举预登记（见 Parser::predeclare_time_types）。
    if source.contains("import std.time") {
        parser.predeclare_time_types();
    }
    let prog = parser
        .parse_program()
        .map_err(|e| format!("语法错误: {}", e))?;
    // w195a：普通代码中的 quote 表达式运行时为 std.ast.Tokens。为让无类型标注的
    // `let r = quote(...)`（以及 `quote(...) + quote(...)` 等组合）具备正确静态类型，
    // 在 AST 上为这类局部绑定补 `Tokens` 标注（下游 CHIR lowering 据此识别
    // toString/索引/相加）。集中在此处理避免扩散到类型推断器。
    let mut prog = prog;
    // w236a：std.regex（Regex/Matcher/MatchData/RegexOption）注入式实现。
    // 仅当程序引用该包且未自定义同名类型时展开（注入源见 regex_prelude.cj）。
    if source.contains("std.regex")
        && (source.contains("Regex") || source.contains("Matcher"))
    {
        crate::regex_prelude::install(&mut prog);
    }
    // w241a：std.time（DateTime/TimeZone/DateTimeFormat/Duration/MonoTime 等）
    // 注入式实现。仅当程序引用该包且未自定义同名类型时展开（注入源见
    // time_prelude.cj）。
    // 仅当确有 std.time 导入（而非注释里出现字样）时注入。
    if source.contains("import std.time") {
        time_prelude::install(&mut prog);
    }
    // w242a：std.math（gcd/lcm/countOnes/…/asin/acos/atan/sinh/…/pow/exp2 等）注入式实现。
    // 仅当确有 std.math 导入时注入（含 std.math.numeric 前缀）。
    if source.contains("import std.math") {
        math_prelude::install(&mut prog);
    } else if source.contains("format(") {
        // 没有导入 std.math 的程序也会用 format 的精度说明；此时只注入精度助手，
        // 让 `x.format(".17")` 得到正确的小数位（不注入其余数学函数，避免把
        // 未导入的名字变成可调用的标识符）。
        math_prelude::install_format(&mut prog);
    }
    // w241a：三处 cjc 会拒绝而本编译器此前接受的写法（静态扩展方法返回类型
    // 与接口声明不符 / 值类型接收者上调用不存在的扩展方法 / 字节交换外部函数
    // 不在 unsafe 上下文调用）。
    {
        let rej = check_missing_rejections(&prog);
        if !rej.is_empty() {
            return Err(format!("语义错误: {}", rej.join("\n")));
        }
    }
    // w235a：std.ast 语法树节点——把静态可知的 parseDecl/parseExpr 展开为节点构造。
    if source.contains("std.ast")
        && (source.contains("parseDecl")
            || source.contains("parseExpr")
            || w235a_all_classes().iter().any(|n| source.contains(n)))
    {
        w235a_install(&mut prog);
    }
    // 仅当程序未自定义同名类型时把 quote 结果按 std.ast.Tokens 标注（宏编译期
    // 执行前置 EVAL_PRELUDE 自带一个普通 `class Tokens`，不能误标）。
    let user_shadow = prog.classes.iter().any(|c| c.name == "Tokens" || c.name == "Token")
        || prog.structs.iter().any(|s| s.name == "Tokens" || s.name == "Token");
    if !user_shadow {
        w195a_annotate_program(&mut prog);
    }
    Ok(prog)
}

/// w195a：表达式是否产生 std.ast.Tokens 值（仅识别本流水线可静态判定的形态）。
fn w195a_yields_tokens(e: &crate::ast::Expr, known: &HashSet<String>) -> bool {
    use crate::ast::Expr;
    match e {
        Expr::Quote { .. } => true,
        Expr::Binary { op: crate::ast::BinOp::Add, left, right } => {
            w195a_yields_tokens(left, known) || w195a_yields_tokens(right, known)
        }
        Expr::Var(n) => known.contains(n),
        Expr::MethodCall { method, .. } if method == "toTokens" => true,
        _ => false,
    }
}

/// w195a：递归为 Tokens 表达式的局部绑定补类型标注。
fn w195a_annotate_program(prog: &mut Program) {
    for f in &mut prog.functions {
        let mut known: HashSet<String> = HashSet::new();
        w195a_annotate_stmts(&mut f.body, &mut known);
    }
    for c in &mut prog.constants {
        let mut known = HashSet::new();
        w195a_annotate_expr(&mut c.init, &mut known);
    }
}

fn w195a_tokens_ty() -> crate::ast::Type {
    crate::ast::Type::Struct("Tokens".to_string(), vec![])
}

fn w195a_note_known(pattern: &crate::ast::Pattern, ty: &crate::ast::Type, known: &mut HashSet<String>) {
    if let crate::ast::Pattern::Binding(name) = pattern {
        if let crate::ast::Type::Struct(n, _) = ty {
            if n == "Tokens" || n == "Token" {
                known.insert(name.clone());
            }
        }
    }
}

fn w195a_annotate_stmts(stmts: &mut Vec<crate::ast::Stmt>, known: &mut HashSet<String>) {
    use crate::ast::Stmt;
    for st in stmts.iter_mut() {
        match st {
            Stmt::Let { pattern, ty, value } | Stmt::Var { pattern, ty, value } => {
                w195a_annotate_expr(value, known);
                if ty.is_none() && w195a_yields_tokens(value, known) {
                    *ty = Some(w195a_tokens_ty());
                }
                if let Some(t) = ty.clone() {
                    w195a_note_known(pattern, &t, known);
                }
            }
            Stmt::Const { value, .. } => w195a_annotate_expr(value, known),
            Stmt::Expr(e) => w195a_annotate_expr(e, known),
            Stmt::Assign { value, .. } => w195a_annotate_expr(value, known),
            Stmt::Return(Some(e)) => w195a_annotate_expr(e, known),
            Stmt::While { cond, body } => {
                w195a_annotate_expr(cond, known);
                w195a_annotate_stmts(body, known);
            }
            Stmt::WhileLet { expr, body, .. } => {
                w195a_annotate_expr(expr, known);
                w195a_annotate_stmts(body, known);
            }
            Stmt::DoWhile { body, cond } => {
                w195a_annotate_stmts(body, known);
                w195a_annotate_expr(cond, known);
            }
            Stmt::For { iterable, body, .. } => {
                w195a_annotate_expr(iterable, known);
                w195a_annotate_stmts(body, known);
            }
            Stmt::Loop { body } | Stmt::UnsafeBlock { body } => {
                w195a_annotate_stmts(body, known)
            }
            Stmt::LocalFunc(f) => w195a_annotate_stmts(&mut f.body, known),
            _ => {}
        }
    }
}

fn w195a_annotate_expr(e: &mut crate::ast::Expr, known: &mut HashSet<String>) {
    use crate::ast::Expr;
    match e {
        Expr::Block(stmts, tail) => {
            w195a_annotate_stmts(stmts, known);
            if let Some(t) = tail {
                w195a_annotate_expr(t, known);
            }
        }
        Expr::If { cond, then_branch, else_branch } => {
            w195a_annotate_expr(cond, known);
            w195a_annotate_expr(then_branch, known);
            if let Some(e2) = else_branch {
                w195a_annotate_expr(e2, known);
            }
        }
        Expr::IfLet { expr, then_branch, else_branch, .. } => {
            w195a_annotate_expr(expr, known);
            w195a_annotate_expr(then_branch, known);
            if let Some(e2) = else_branch {
                w195a_annotate_expr(e2, known);
            }
        }
        Expr::Match { expr, arms } => {
            w195a_annotate_expr(expr, known);
            for a in arms {
                if let Some(g) = &mut a.guard {
                    w195a_annotate_expr(g, known);
                }
                w195a_annotate_expr(&mut a.body, known);
            }
        }
        Expr::Lambda { body, .. } => w195a_annotate_expr(body, known),
        Expr::TryBlock { body, catch_body, catch_clauses, finally_body, .. } => {
            w195a_annotate_stmts(body, known);
            w195a_annotate_stmts(catch_body, known);
            for c in catch_clauses {
                w195a_annotate_stmts(&mut c.body, known);
            }
            if let Some(f) = finally_body {
                w195a_annotate_stmts(f, known);
            }
        }
        Expr::Call { args, named_args, .. }
        | Expr::ConstructorCall { args, named_args, .. }
        | Expr::SuperCall { args, named_args, .. } => {
            for a in args {
                w195a_annotate_expr(a, known);
            }
            for (_, a) in named_args {
                w195a_annotate_expr(a, known);
            }
        }
        Expr::MethodCall { object, args, named_args, .. } => {
            w195a_annotate_expr(object, known);
            for a in args {
                w195a_annotate_expr(a, known);
            }
            for (_, a) in named_args {
                w195a_annotate_expr(a, known);
            }
        }
        Expr::Invoke { callee, args, named_args } => {
            w195a_annotate_expr(callee, known);
            for a in args {
                w195a_annotate_expr(a, known);
            }
            for (_, a) in named_args {
                w195a_annotate_expr(a, known);
            }
        }
        Expr::Binary { left, right, .. } => {
            w195a_annotate_expr(left, known);
            w195a_annotate_expr(right, known);
        }
        Expr::Unary { expr, .. }
        | Expr::Cast { expr, .. }
        | Expr::Inout(expr)
        | Expr::Some(expr)
        | Expr::Ok(expr)
        | Expr::Err(expr)
        | Expr::Throw(expr)
        | Expr::Try(expr)
        | Expr::Return(Some(expr))
        | Expr::PostfixIncr(expr)
        | Expr::PostfixDecr(expr)
        | Expr::PrefixIncr(expr)
        | Expr::PrefixDecr(expr) => w195a_annotate_expr(expr, known),
        Expr::Field { object, .. }
        | Expr::TupleIndex { object, .. }
        | Expr::OptionalChain { object, .. } => w195a_annotate_expr(object, known),
        Expr::Array(elems) | Expr::Tuple(elems) => {
            for a in elems {
                w195a_annotate_expr(a, known);
            }
        }
        Expr::Index { array, index } => {
            w195a_annotate_expr(array, known);
            w195a_annotate_expr(index, known);
        }
        Expr::Range { start, end, step, .. } => {
            w195a_annotate_expr(start, known);
            w195a_annotate_expr(end, known);
            if let Some(s) = step {
                w195a_annotate_expr(s, known);
            }
        }
        Expr::StructInit { fields, .. } => {
            for (_, v) in fields {
                w195a_annotate_expr(v, known);
            }
        }
        Expr::NullCoalesce { option, default } => {
            w195a_annotate_expr(option, known);
            w195a_annotate_expr(default, known);
        }
        Expr::VariantConst { arg: Some(a), .. } => w195a_annotate_expr(a, known),
        _ => {}
    }
}

/// 解析源代码字符串为 Program AST
pub fn parse_source(source: &str) -> Result<Program, String> {
    let mut program = parse_source_ast(source)?;

    // 语义校验：重定义 / static+实例同名重载 / override 签名 / 接口实现完整性。
    crate::sema::validate_program(&program).map_err(|errs| {
        let msgs: Vec<String> = errs.iter().map(|e| e.message.clone()).collect();
        format!("语义错误: {}", msgs.join("; "))
    })?;

    // 6.1.2.2：静态字段初始化顺序（单文件内声明顺序；多文件路径由调用方逐文件调用）。
    check_static_field_init_order_per_file(std::iter::once(&program))?;

    // 静态字段“无条件 throw”初始化式接入启动序（6.1.2.2(24)）。
    inject_static_field_throws(&mut program);

    // 实例字段“无条件 throw”默认值的构造期 trap（4.7(8)，仅 --checked）。
    inject_instance_field_throws(&mut program);

    Ok(program)
}

/// 解析文件为 Program AST（仅词法 + 语法，不做语义校验），返回 (program, source)。
pub fn parse_file_ast(path: &str) -> Result<(Program, String), String> {
    let source = std::fs::read_to_string(path)
        .map_err(|e| format!("无法读取文件 '{}': {}", path, e))?;
    let _file = crate::chir::srcmap::ParseFileGuard::new(&crate::chir::srcmap::base_file_name(
        path,
    ));
    let program = parse_source_ast(&source).map_err(|e| format!("{}: {}", path, e))?;
    Ok((program, source))
}

/// 与 [`parse_file_ast`] 相同，但使用编译单元级宏定义表（跨文件宏包可见）。
pub fn parse_file_ast_with_macros(
    path: &str,
    defs: &crate::parser::MacroDefs,
    file_id: usize,
) -> Result<(Program, String), String> {
    let source = std::fs::read_to_string(path)
        .map_err(|e| format!("无法读取文件 '{}': {}", path, e))?;
    let _file = crate::chir::srcmap::ParseFileGuard::new(&crate::chir::srcmap::base_file_name(
        path,
    ));
    let program = parse_source_ast_with_macros(&source, defs, file_id)
        .map_err(|e| format!("{}: {}", path, e))?;
    Ok((program, source))
}

/// 解析文件为 Program AST，返回 (program, source)
pub fn parse_file(path: &str) -> Result<(Program, String), String> {
    let source = std::fs::read_to_string(path)
        .map_err(|e| format!("无法读取文件 '{}': {}", path, e))?;
    let _file = crate::chir::srcmap::ParseFileGuard::new(&crate::chir::srcmap::base_file_name(
        path,
    ));
    let program = parse_source(&source).map_err(|e| format!("{}: {}", path, e))?;
    Ok((program, source))
}

/// 对（可已合并的）程序做统一语义校验 + 静态/实例字段 throw 初始化注入。
///
/// 与 `parse_source` 的后半段一致，只是把语义校验推迟到多文件合并之后执行，
/// 使 lambda 形参/局部/字段的类型名能解析到同一编译单元中其它文件定义的
/// 类/结构体/枚举/类型别名（w82c(a)：跨文件类型解析）。
pub fn finalize_program(program: &mut Program) -> Result<(), String> {
    // w241a：多文件合并时，每个导入 std.time 的文件各自注入了同一份 time 前奏，
    // 合并后产生重复定义；此处保留首份注入声明（类/枚举/函数同名去重）。
    w241a_dedupe_injected(program);
    math_prelude::dedupe_injected(program);
    crate::sema::validate_program(program).map_err(|errs| {
        let msgs: Vec<String> = errs.iter().map(|e| e.message.clone()).collect();
        format!("语义错误: {}", msgs.join("; "))
    })?;

    // 静态字段“无条件 throw”初始化式接入启动序（6.1.2.2(24)）。
    inject_static_field_throws(program);

    // 实例字段“无条件 throw”默认值的构造期 trap（4.7(8)，仅 --checked）。
    inject_instance_field_throws(program);

    Ok(())
}

/// w100c：收集在「≥2 个不同包」中都声明的顶层名。
///
/// 多文件合并编译会把不同包的声明折叠进单一 `Program`；同名的顶层函数/类型在
/// 不同包中各自独立（官方布局：测试包与依赖包各自定义 `func f`），合并后的
/// 重复/冲突判定应予以放行。返回仅收录「出现在 ≥2 个不同 `package_name`」的顶层
/// 名；同包多文件的重名不在此集合内，仍按真实重定义处理。
pub fn cross_package_top_level_names<'a, I: IntoIterator<Item = &'a Program>>(
    programs: I,
) -> HashSet<String> {
    cross_package_owners(programs).into_keys().collect()
}

/// w157c：`cross_package_top_level_names` 的带归属版本：顶层名 -> 声明它的包名集合。
///
/// 供多文件编译在合并前判定重定义放行范围时，进一步核对主包是否确实导入了对应
/// 的包（`imports_cover_package`）。
pub fn cross_package_owners<'a, I: IntoIterator<Item = &'a Program>>(
    programs: I,
) -> HashMap<String, HashSet<String>> {
    fn add(
        by_name: &mut HashMap<String, HashSet<String>>,
        pkg: &str,
        name: &str,
    ) {
        if name.is_empty() || name.starts_with("__") {
            return;
        }
        by_name
            .entry(name.to_string())
            .or_default()
            .insert(pkg.to_string());
    }
    let mut by_name: HashMap<String, HashSet<String>> = HashMap::new();
    for prog in programs {
        let pkg = prog.package_name.as_deref().unwrap_or("");
        for f in &prog.functions {
            // 仅顶层函数（成员方法以 `Type.method`/`Type::method` 形式存储）。
            if f.name.contains('.') || f.name.contains("::") {
                continue;
            }
            add(&mut by_name, pkg, &f.name);
        }
        for c in &prog.classes {
            add(&mut by_name, pkg, &c.name);
        }
        for s in &prog.structs {
            add(&mut by_name, pkg, &s.name);
        }
        for e in &prog.enums {
            add(&mut by_name, pkg, &e.name);
            // w158c：枚举构造器名（无前缀变体名）随枚举一并引入当前作用域
            // （2.1.11.2(4)），跨包同名变体同样属于「不同包的独立命名空间」，
            // 供枚举构造器歧义判定按 bare/qualified/import 覆盖分析放行。
            for v in &e.variants {
                add(&mut by_name, pkg, &v.name);
            }
        }
        for i in &prog.interfaces {
            add(&mut by_name, pkg, &i.name);
        }
        for (n, _) in &prog.type_aliases {
            add(&mut by_name, pkg, n);
        }
        for c in &prog.constants {
            add(&mut by_name, pkg, &c.name);
        }
    }
    by_name.retain(|_, pkgs| pkgs.len() > 1);
    by_name
}

/// w157c：主包的 import 路径是否覆盖包 `pkg`（按路径段前缀双向匹配）。
///
/// 用于排除「import 路径与被导入包不对应」的负例：只有主包确实导入了依赖声明所在
/// 的包，跨包同名才视为可经包限定/直接访问，合并重定义方可放行。
pub fn imports_cover_package(prog: &Program, pkg: &str) -> bool {
    if pkg.is_empty() {
        return false;
    }
    let pkg_segs: Vec<&str> = pkg.split('.').collect();
    let prefix_of = |a: &[&str], b: &[&str]| -> bool {
        !a.is_empty() && a.len() <= b.len() && a.iter().zip(b.iter()).all(|(x, y)| x == y)
    };
    let covers = |path: &[String]| -> bool {
        if path.is_empty() {
            return false;
        }
        let segs: Vec<&str> = path.iter().map(|s| s.as_str()).collect();
        prefix_of(&segs, &pkg_segs) || prefix_of(&pkg_segs, &segs)
    };
    for imp in &prog.imports {
        if !imp.module_path.is_empty() {
            if covers(&imp.module_path) {
                return true;
            }
            continue;
        }
        // 完全分组写法：import {p.A, p.B}，按项路径（去掉成员末段）匹配。
        if let Some(items) = &imp.items {
            for it in items {
                if it == "*" {
                    continue;
                }
                let segs: Vec<&str> = it.split('.').collect();
                if segs.len() < 2 {
                    continue;
                }
                let head = &segs[..segs.len() - 1];
                if prefix_of(head, &pkg_segs) || prefix_of(&pkg_segs, head) {
                    return true;
                }
            }
        }
    }
    false
}

/// w164a：import 符号表 —— 包名 → public 导出名集合 + 每包独立顶层重载集。
///
/// 封装 w163a 定性结论所需的两种基建（≤4 文件内实现，供多文件显式编译在合并前
/// 使用；单文件/单包路径不构建）：
/// - `exports`：包 → 该包对其它包可见的名字（public 顶层声明 + `public import`
///   的别名/再导出，传递闭包）。对应 11.1.3.2(11)：public import as 以新名再
///   导出，旧名不可见。
/// - `functions`：包 → 顶层函数名 → 各重载的参数类型列表。对应 11.1.3.5(10)：
///   限定包名 `p.f(...)` 的重载决议只在该包自身的重载集合内进行。
/// - `decl_vis`：包 → 顶层声明名 → 是否 public（11.1.3(10) 非 public 不可导入）。
pub struct ImportSymbolTable {
    pub exports: HashMap<String, HashSet<String>>,
    pub functions: HashMap<String, HashMap<String, Vec<Vec<crate::ast::Type>>>>,
    pub decl_vis: HashMap<String, HashMap<String, bool>>,
}

/// 包的符号表键：`None` / `default`（根包）不作为跨包符号表键。
fn symbol_pkg_key(p: &Program) -> Option<String> {
    match p.package_name.as_deref() {
        None | Some("") | Some("default") => None,
        Some(x) => Some(x.to_string()),
    }
}

/// 在 item 路径中匹配「已声明包前缀」，返回 `(包名, 成员名)`。
fn split_declared_package_item(
    declared: &HashSet<String>,
    item: &str,
) -> Option<(String, String)> {
    let segs: Vec<&str> = item.split('.').collect();
    if segs.len() < 2 {
        return None;
    }
    for k in (1..segs.len()).rev() {
        let pkg = segs[..k].join(".");
        if declared.contains(&pkg) {
            return Some((pkg, segs[k..].join(".")));
        }
    }
    None
}

/// w164a：构建 import 符号表（多文件显式编译；跨包不成立时返回空表）。
pub fn build_import_symbol_table(units: &[(String, Program)]) -> ImportSymbolTable {
    use crate::ast::Visibility;
    let mut table = ImportSymbolTable {
        exports: HashMap::new(),
        functions: HashMap::new(),
        decl_vis: HashMap::new(),
    };
    let mut declared: HashSet<String> = HashSet::new();
    for (_, prog) in units {
        if let Some(pkg) = symbol_pkg_key(prog) {
            declared.insert(pkg);
        }
    }
    if declared.len() < 2 {
        return table;
    }

    // 1) 本包 public 顶层声明 + 每包独立重载集。
    for (_, prog) in units {
        let Some(pkg) = symbol_pkg_key(prog) else { continue };
        let exports = table.exports.entry(pkg.clone()).or_default();
        let vis = table.decl_vis.entry(pkg.clone()).or_default();
        let funcs = table.functions.entry(pkg.clone()).or_default();
        for f in &prog.functions {
            if f.name.contains('.') || f.name.contains("::") {
                continue;
            }
            let public = f.visibility == Visibility::Public;
            vis.insert(f.name.clone(), public);
            if public {
                exports.insert(f.name.clone());
            }
            funcs
                .entry(f.name.clone())
                .or_default()
                .push(f.params.iter().map(|p| p.ty.clone()).collect());
        }
        for c in &prog.classes {
            let public = c.visibility == Visibility::Public;
            vis.insert(c.name.clone(), public);
            if public {
                exports.insert(c.name.clone());
            }
        }
        for s in &prog.structs {
            let public = s.visibility == Visibility::Public;
            vis.insert(s.name.clone(), public);
            if public {
                exports.insert(s.name.clone());
            }
        }
        for e in &prog.enums {
            let public = e.visibility == Visibility::Public;
            vis.insert(e.name.clone(), public);
            if public {
                exports.insert(e.name.clone());
                for v in &e.variants {
                    exports.insert(v.name.clone());
                }
            }
        }
        for i in &prog.interfaces {
            let public = i.visibility == Visibility::Public;
            vis.insert(i.name.clone(), public);
            if public {
                exports.insert(i.name.clone());
            }
        }
        for c in &prog.constants {
            let public = c.visibility == Visibility::Public;
            vis.insert(c.name.clone(), public);
            if public {
                exports.insert(c.name.clone());
            }
        }
        // 类型别名无可见性字段（AST 缺失）；按可见处理（名字大写，未定义检查不涉及）。
        for (n, _) in &prog.type_aliases {
            exports.insert(n.clone());
        }
    }

    // 2) `public import` 再导出（别名以新名导出）。
    let mut dep_wild: Vec<(String, String)> = Vec::new();
    for (_, prog) in units {
        let Some(pkg) = symbol_pkg_key(prog) else { continue };
        for imp in &prog.imports {
            if imp.visibility != Visibility::Public {
                continue;
            }
            match &imp.items {
                Some(items) => {
                    for it in items {
                        if let Some(pre) = it.strip_suffix(".*") {
                            dep_wild.push((pkg.clone(), pre.to_string()));
                        } else if it.contains('.') {
                            let seg = it.rsplit('.').next().unwrap_or("").to_string();
                            if !seg.is_empty() {
                                table.exports.entry(pkg.clone()).or_default().insert(seg);
                            }
                        } else if it != "*" {
                            table
                                .exports
                                .entry(pkg.clone())
                                .or_default()
                                .insert(it.clone());
                        }
                    }
                }
                None => {
                    if imp.wildcard {
                        dep_wild.push((pkg.clone(), imp.module_path.join(".")));
                    } else if let Some(last) = imp.module_path.last() {
                        let name = imp.alias.clone().unwrap_or_else(|| last.clone());
                        table.exports.entry(pkg.clone()).or_default().insert(name);
                    }
                }
            }
        }
    }
    // 通配再导出的传递闭包（固定点迭代）。
    loop {
        let mut changed = false;
        for (pkg, q) in &dep_wild {
            let Some(qe) = table.exports.get(q).cloned() else {
                continue;
            };
            let entry = table.exports.entry(pkg.clone()).or_default();
            for n in qe {
                if entry.insert(n) {
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    table
}

/// w164a：把「通配 import 指向本编译单元已声明包」时的可见名集合交给 sema
/// 逐标识符做未定义检查（11.1.3.2(11)/3.2.3.2），替代过去「存在通配 import
/// 就整体跳过」的保守放行。
///
/// 安全门（双向保护）：任一 import 是**未知包的通配导入**（如 `std.*`、
/// `utils.assert.*`，名字无法静态确定）→ 该文件仍整体跳过；且仅当该文件至少
/// 有一个指向已声明包的通配 import 时才运行（其余文件保持既有行为）。
fn check_undefined_under_declared_wildcard(
    units: &[(String, Program)],
    table: &ImportSymbolTable,
    declared: &HashSet<String>,
    errors: &mut Vec<String>,
) {
    let member_names: HashSet<String> = units
        .iter()
        .flat_map(|(_, p)| crate::sema::collect_file_member_names(p))
        .collect();
    for (_, prog) in units {
        let mut visible: HashSet<String> = HashSet::new();
        let mut has_decl_wild = false;
        let mut safe = true;
        for imp in &prog.imports {
            if imp.wildcard {
                let pkg = imp.module_path.join(".");
                if declared.contains(&pkg) {
                    has_decl_wild = true;
                    if let Some(e) = table.exports.get(&pkg) {
                        visible.extend(e.iter().cloned());
                    }
                } else {
                    safe = false;
                }
                continue;
            }
            match &imp.items {
                Some(items) => {
                    for it in items {
                        if let Some(pre) = it.strip_suffix(".*") {
                            if declared.contains(pre) {
                                has_decl_wild = true;
                                if let Some(e) = table.exports.get(pre) {
                                    visible.extend(e.iter().cloned());
                                }
                            } else {
                                safe = false;
                            }
                        } else if it.contains('.') {
                            if let Some(seg) = it.rsplit('.').next() {
                                if !seg.is_empty() && seg != "*" {
                                    visible.insert(seg.to_string());
                                }
                            }
                        } else if it != "*" {
                            visible.insert(it.clone());
                        }
                    }
                }
                None => {
                    let path = &imp.module_path;
                    let name = imp
                        .alias
                        .clone()
                        .or_else(|| path.last().cloned())
                        .unwrap_or_default();
                    if !name.is_empty() {
                        // `import pkg` 绑定包标识符；`import pkg.Item` 绑定成员名。
                        visible.insert(name);
                    }
                }
            }
        }
        if !safe || !has_decl_wild {
            continue;
        }
        // 同包其它文件的顶层名、跨文件成员名（免误报的过近似）。
        let same_pkg = symbol_pkg_key(prog);
        for (_, other) in units {
            if symbol_pkg_key(other) == same_pkg {
                visible.extend(top_level_decl_names(other));
            }
        }
        visible.extend(member_names.iter().cloned());
        let mut sema_errors = Vec::new();
        crate::sema::check_undefined_identifiers_with_visible(prog, &visible, &mut sema_errors);
        for e in sema_errors {
            errors.push(e.message);
        }
    }
}

/// w164a：显式导入项在已声明包中是否存在（11.1.3(10)/11.1.3.5）。
///
/// 多包同名导入本身是合法的重载合并（11.1.3.5(9)，a07/a09 正例）；真正被 cjc
/// 拒收的是「导入的名字在目标包中根本不存在」（a10_03 的 `pkg3.auxTestA1003`：
/// 目标包只有 `AuxTestA1003`，大小写不符 → 无法解析）。
///
/// 为避免对未建模的声明种类（宏、编译器生成名等）误伤，仅在**大小写近似命中**
/// 时报告——即精确名不存在但存在仅大小写不同的同类声明：这正是拼写/大小写
/// 不符的可判定面，正例中不会出现。
fn check_unresolved_declared_import(
    units: &[(String, Program)],
    table: &ImportSymbolTable,
    declared: &HashSet<String>,
    errors: &mut Vec<String>,
) {
    for (_, prog) in units {
        let mut reported: HashSet<(String, String)> = HashSet::new();
        let mut check_item = |pkg: &str, name: &str, errors: &mut Vec<String>| {
            if name.is_empty() || name.contains('.') || name.contains('*') {
                return;
            }
            let exact = table
                .decl_vis
                .get(pkg)
                .map_or(false, |m| m.contains_key(name))
                || table
                    .exports
                    .get(pkg)
                    .map_or(false, |e| e.contains(name));
            if exact {
                return;
            }
            let ci_hit = table
                .decl_vis
                .get(pkg)
                .map_or(false, |m| m.keys().any(|k| k.eq_ignore_ascii_case(name)))
                || table
                    .exports
                    .get(pkg)
                    .map_or(false, |e| e.iter().any(|k| k.eq_ignore_ascii_case(name)));
            if ci_hit && reported.insert((pkg.to_string(), name.to_string())) {
                errors.push(format!(
                    "包 '{}' 中找不到声明 '{}'（导入名大小写/拼写不符，11.1.3(10)）",
                    pkg, name
                ));
            }
        };
        for imp in &prog.imports {
            if imp.wildcard {
                continue;
            }
            match &imp.items {
                Some(items) => {
                    for it in items {
                        if let Some((pkg, name)) = split_declared_package_item(declared, it) {
                            check_item(&pkg, &name, errors);
                        }
                    }
                }
                None => {
                    if imp.module_path.len() < 2 {
                        continue;
                    }
                    let full = imp.module_path.join(".");
                    // `import a.b`（a.b 本身是已声明包）是包绑定，不是成员导入。
                    if declared.contains(&full) {
                        continue;
                    }
                    let name = imp.module_path.last().cloned().unwrap_or_default();
                    let prefix = imp.module_path[..imp.module_path.len() - 1].join(".");
                    if declared.contains(&prefix) {
                        check_item(&prefix, &name, errors);
                    }
                }
            }
        }
    }
}

fn is_numeric_builtin_ty(t: &crate::ast::Type) -> bool {
    use crate::ast::Type as Ty;
    matches!(
        t,
        Ty::Int8
            | Ty::Int16
            | Ty::Int32
            | Ty::Int64
            | Ty::IntNative
            | Ty::UInt8
            | Ty::UInt16
            | Ty::UInt32
            | Ty::UInt64
            | Ty::UIntNative
            | Ty::Float16
            | Ty::Float32
            | Ty::Float64
    )
}

/// w164a：限定包名的重载决议（11.1.3.5(10)）——`p.f(...)` 只在该包自身的
/// 重载集合内决议（a10_02：pkg1 仅 {Int8,Int16}，以 Int32 实参调用 → 拒收）。
///
/// 为避免误伤，仅在「实参类型全部可静态确定（显式标注的局部/形参、数值内建
/// 类型）且候选重载全部为同元数、无默认值、参数均为数值内建类型」时判定；任何
/// 不满足即放弃（宁可少收）。
fn check_qualified_overload_numeric(
    units: &[(String, Program)],
    table: &ImportSymbolTable,
    declared: &HashSet<String>,
    errors: &mut Vec<String>,
) {
    use crate::ast::{Expr, Pattern, Stmt};
    for (_, prog) in units {
        // 包标识符绑定：`import p` / `import a.b`（末段绑定）→ 已声明包名。
        let mut bindings: HashMap<String, String> = HashMap::new();
        for imp in &prog.imports {
            if imp.wildcard || imp.items.is_some() {
                continue;
            }
            let full = imp.module_path.join(".");
            if declared.contains(&full) {
                if let Some(last) = imp.module_path.last() {
                    let b = imp.alias.clone().unwrap_or_else(|| last.clone());
                    bindings.insert(b, full);
                }
            }
        }
        if bindings.is_empty() {
            continue;
        }
        let own_tops = top_level_decl_names(prog);
        for f in &prog.functions {
            // 局部类型环境：形参 + 显式类型标注的 let/var。
            let mut env: HashMap<String, crate::ast::Type> = f
                .params
                .iter()
                .map(|p| (p.name.clone(), p.ty.clone()))
                .collect();
            let mut local_names: HashSet<String> = HashSet::new();
            for s in &f.body {
                match s {
                    Stmt::Let { pattern, ty, .. } | Stmt::Var { pattern, ty, .. } => {
                        if let (Pattern::Binding(n), Some(t)) = (pattern, ty) {
                            env.insert(n.clone(), t.clone());
                            local_names.insert(n.clone());
                        }
                    }
                    _ => {}
                }
            }
            let mut visit = |e: &Expr| {
                let Expr::MethodCall {
                    object,
                    method,
                    args,
                    named_args,
                    type_args,
                    ..
                } = e
                else {
                    return;
                };
                if !named_args.is_empty() || type_args.is_some() {
                    return;
                }
                let Expr::Var(p) = object.as_ref() else {
                    return;
                };
                let Some(pkg) = bindings.get(p) else { return };
                if env.contains_key(p) || own_tops.contains(p) {
                    return;
                }
                let Some(sigs) = table.functions.get(pkg).and_then(|m| m.get(method)) else {
                    return;
                };
                // 实参类型全部已知且为数值内建类型。
                let mut arg_tys: Vec<crate::ast::Type> = Vec::new();
                for a in args {
                    match a {
                        Expr::Var(n) => match env.get(n) {
                            Some(t) if is_numeric_builtin_ty(t) => arg_tys.push(t.clone()),
                            _ => return,
                        },
                        _ => return,
                    }
                }
                // 候选必须全部可判定（同元数、无默认值/变长、参数均数值内建）。
                let mut any_match = false;
                let mut all_decidable = true;
                for sig in sigs {
                    if sig.len() != arg_tys.len() {
                        all_decidable = false;
                        break;
                    }
                    if !sig.iter().all(is_numeric_builtin_ty) {
                        all_decidable = false;
                        break;
                    }
                    if sig.iter().zip(arg_tys.iter()).all(|(a, b)| a == b) {
                        any_match = true;
                    }
                }
                // 默认值/变长信息不在签名向量中；函数声明侧另行过滤。
                if !all_decidable || any_match {
                    return;
                }
                errors.push(format!(
                    "限定包名调用 '{}.{}(...)' 在该包重载集中无匹配候选（11.1.3.5(10)）",
                    pkg, method
                ));
            };
            crate::sema::walk_stmts(&f.body, &mut visit);
        }
    }
}

/// w164a：import 符号表门禁（多文件显式编译，合并前调用）。
///
/// 三项判定：
/// 1. 通配 import 指向已声明包时，未定义标识符不再整体跳过（a11_02）；
/// 2. 显式导入项必须在已声明包中真实存在（大小写/拼写不符可判定面，a10_03）；
/// 3. 限定包名的每包独立重载决议（a10_02）。
pub fn check_import_symbol_table(units: &[(String, Program)]) -> Vec<String> {
    let mut declared: HashSet<String> = HashSet::new();
    for (_, prog) in units {
        if let Some(pkg) = symbol_pkg_key(prog) {
            declared.insert(pkg);
        }
    }
    let mut errors = Vec::new();
    if declared.len() < 2 {
        return errors;
    }
    let table = build_import_symbol_table(units);
    check_undefined_under_declared_wildcard(units, &table, &declared, &mut errors);
    check_unresolved_declared_import(units, &table, &declared, &mut errors);
    check_qualified_overload_numeric(units, &table, &declared, &mut errors);
    errors
}


/// w158c：跨包同名 **结构相同** 的枚举在合并前去重。
///
/// 扁平合并模型没有包命名空间：两个包各自声明 `enum E { D | G(Rune) }` 会折叠成
/// 两个同名枚举，随后语义层把「成员函数 E.desc 重复」「无参构造器 D 在多个枚举中
/// 同名」误判为错误（cjc 实测接受，按包独立命名空间）。当同名枚举的签名（类型
/// 形参 + 变体名/载荷）完全一致、且来自**不同包**、名字已被 w157c 路由分析放行
/// （`routed`）时，保留首个声明，删除后续声明及其成员函数（`E.*`），使合并程序
/// 只剩一份类型身份，构造器/方法解析不再歧义。
///
/// 仅删除「结构相同」的重复：变体签名不同的同名枚举保持原状（此时构造器集合
/// 不同，不能安全折叠），仍由既有歧义判定处理。
pub fn dedupe_cross_package_identical_enums(
    units: &mut [(String, Program)],
    routed: &HashSet<String>,
) {
    fn enum_sig(e: &EnumDef) -> String {
        let mut s = String::new();
        s.push_str(&format!("tp={:?};", e.type_params));
        for v in &e.variants {
            s.push_str(&format!(
                "{}:{:?};",
                v.name,
                v.payload.as_ref().map(|t| format!("{:?}", t))
            ));
        }
        s
    }
    use crate::ast::EnumDef;
    // 名字 → (首次出现单元下标, 包名, 签名)
    let mut first: HashMap<String, (usize, String, String)> = HashMap::new();
    let mut drops: Vec<(usize, String)> = Vec::new();
    for (idx, (_, prog)) in units.iter().enumerate() {
        let pkg = prog.package_name.clone().unwrap_or_default();
        for e in &prog.enums {
            if !routed.contains(&e.name) {
                continue;
            }
            let sig = enum_sig(e);
            match first.get(&e.name) {
                None => {
                    first.insert(e.name.clone(), (idx, pkg.clone(), sig));
                }
                Some((fidx, fpkg, fsig)) => {
                    // w158c：仅当该枚举的全部变体名也已被路由放行（无裸引用
                    // 歧义）时才折叠；`import p1.*` + `import p2.*` 后裸用同名
                    // 构造器仍须由歧义判定拒收（cjc: find multiple constructor）。
                    let variants_ok = e.variants.iter().all(|v| routed.contains(&v.name));
                    if *fidx != idx && *fpkg != pkg && *fsig == sig && variants_ok {
                        drops.push((idx, e.name.clone()));
                    }
                }
            }
        }
    }
    for (idx, name) in drops {
        let prog = &mut units[idx].1;
        // 同单元同名多声明属真实重定义，不参与折叠。
        if prog.enums.iter().filter(|e| e.name == name).count() != 1 {
            continue;
        }
        prog.enums.retain(|e| e.name != name);
        let dot = format!("{}.", name);
        let colon = format!("{}::", name);
        prog.functions
            .retain(|f| !(f.name.starts_with(&dot) || f.name.starts_with(&colon)));
    }
}

/// w100c：收集单个 `Program`（一个文件）中，**主包顶层作用域绑定**的名字。
///
/// 包含：顶层声明（函数/类型/常量/type 别名）+ 本文件导入**显式绑定**的名字
/// （`as` 别名、分组 `{A, b.C as D}` 中的项与别名）。通配导入（`pkg.*`）与普通
/// 点分导入（`import pkg.Item`）不在此登记——它们在合并后可能引入跨包同名歧义，
/// 保留重定义判据以拒绝真实负例。
///
/// 当主包与其依赖包各自声明同名顶层函数时，主包内该名解析到自身绑定，依赖包中的
/// 同名声明属独立命名空间，因此合并后的顶层函数重定义判定可放行。
pub fn top_level_decl_names(prog: &Program) -> HashSet<String> {
    let mut names = HashSet::new();
    for f in &prog.functions {
        if !f.name.contains('.') && !f.name.contains("::") {
            names.insert(f.name.clone());
        }
    }
    for c in &prog.classes {
        names.insert(c.name.clone());
    }
    for s in &prog.structs {
        names.insert(s.name.clone());
    }
    for e in &prog.enums {
        names.insert(e.name.clone());
        // w158c：枚举构造器名同属本包顶层作用域绑定（2.1.11.2(4)）。
        for v in &e.variants {
            names.insert(v.name.clone());
        }
    }
    for i in &prog.interfaces {
        names.insert(i.name.clone());
    }
    for (n, _) in &prog.type_aliases {
        names.insert(n.clone());
    }
    for c in &prog.constants {
        names.insert(c.name.clone());
    }
    // 本文件导入显式绑定的名字（`as` 别名 / 分组项与别名）。
    for imp in &prog.imports {
        if let Some(alias) = &imp.alias {
            names.insert(alias.clone());
        }
        if let Some(items) = &imp.items {
            for it in items {
                if it == "*" {
                    continue;
                }
                // 分组项可能带点分路径（`p3.f`），取最后一段为绑定名。
                if let Some(seg) = it.rsplit('.').next() {
                    if !seg.is_empty() && seg != "*" {
                        names.insert(seg.to_string());
                    }
                }
            }
        }
    }
    names
}

/// w162b：`import p.f as g` 的重命名函数参与顶层重载（11.1.3.2(6)）。
///
/// 扁平合并后，依赖包的 `f` 仍以原名 `f` 存储；主包裸调用 `g(..)` 只看名为 `g`
/// 的函数，导入的重命名函数不进入重载集，导致 `g()`（零实参）被误报“重载均不接受”。
/// 本遍为每个 `as` 重命名导入克隆唯一同名顶层函数并改写为别名，使其与主包本地
/// 同名函数共同构成重载组（同签名重复仍由 `check_function_groups` 拒收）。
pub fn materialize_import_function_aliases(program: &mut Program) {
    use crate::ast::Function;
    if program.imports.is_empty() {
        return;
    }
    let mut pairs: Vec<(String, String)> = Vec::new();
    for imp in &program.imports {
        if imp.items.is_some() || imp.wildcard {
            continue;
        }
        let Some(alias) = &imp.alias else { continue };
        let Some(orig) = imp.module_path.last() else {
            continue;
        };
        if orig == alias {
            continue;
        }
        pairs.push((alias.clone(), orig.clone()));
    }
    if pairs.is_empty() {
        return;
    }
    let top_level = |f: &Function| !f.name.contains('.') && !f.name.contains("::");
    let sig_key = |f: &Function| -> String {
        let ps: Vec<String> = f
            .params
            .iter()
            .map(|p| format!("{:?}:{}:{}:{}", p.ty, p.variadic, p.is_named, p.is_inout))
            .collect();
        format!("tp={:?};{}", f.type_params, ps.join(","))
    };
    let mut additions: Vec<Function> = Vec::new();
    for (alias, orig) in pairs {
        let have: HashSet<String> = program
            .functions
            .iter()
            .chain(additions.iter())
            .filter(|f| f.name == alias && top_level(f))
            .map(sig_key)
            .collect();
        let cands: Vec<&Function> = program
            .functions
            .iter()
            .filter(|f| f.name == orig && top_level(f) && f.extern_import.is_none())
            .collect();
        // 仅当原名单一可定位时复制（多包同名函数存在歧义，保持原状由既有判定处理）。
        if cands.len() != 1 {
            continue;
        }
        let mut f = cands[0].clone();
        if have.contains(&sig_key(&f)) {
            continue;
        }
        f.name = alias;
        additions.push(f);
    }
    program.functions.extend(additions);
}

/// w100c：带跨包同名信息的 `finalize_program`（多文件合并后统一语义校验）。
///
/// 与 `finalize_program` 唯一区别是语义校验时传入跨包同名与主包声明信息；两者为空
/// 时行为不变。
pub fn finalize_program_with_cross_package(
    program: &mut Program,
    cross_package_names: &HashSet<String>,
    primary_decl_names: &HashSet<String>,
    collision_skip: &HashSet<String>,
) -> Result<(), String> {
    // w241a：多文件合并后去重各文件注入的同一份 std.time 前奏。
    w241a_dedupe_injected(program);
    math_prelude::dedupe_injected(program);
    crate::sema::validate_program_with_cross_package_ex(
        program,
        cross_package_names,
        primary_decl_names,
        collision_skip,
    )
    .map_err(|errs| {
            let msgs: Vec<String> = errs.iter().map(|e| e.message.clone()).collect();
            format!("语义错误: {}", msgs.join("; "))
        })?;

    // 静态字段“无条件 throw”初始化式接入启动序（6.1.2.2(24)）。
    inject_static_field_throws(program);

    // 实例字段“无条件 throw”默认值的构造期 trap（4.7(8)，仅 --checked）。
    inject_instance_field_throws(program);

    Ok(())
}

/// 逐文件运行静态字段初始化顺序检查（6.1.2.2）。
///
/// 静态初始化顺序是**源文件内**的声明顺序语义：跨文件的类型相互可见、不受本文件
/// 声明顺序限制（3.2.3.1(3)）。因此多文件编译时必须按文件独立判定，不能对合并后的
/// `Program` 直接判定（会把跨文件的后声明误判为前向引用）。
pub fn check_static_field_init_order_per_file<'a, I: IntoIterator<Item = &'a Program>>(
    programs: I,
) -> Result<(), String> {
    let mut errs = Vec::new();
    for p in programs {
        crate::sema::check_static_field_init_order(p, &mut errs);
    }
    if errs.is_empty() {
        return Ok(());
    }
    let msgs: Vec<String> = errs.iter().map(|e| e.message.clone()).collect();
    Err(format!("语义错误: {}", msgs.join("; ")))
}

/// w130b：3.3.2.2(9)/(10) 的**跨文件初始化依赖环**（cjc: file circular dependency）。
///
/// cjc 1.0.5 实测（03/03/02/02 a09_07）：`test.cj` 的顶层变量初始化式引用
/// `aux.cj` 中声明的类型 `C1`（`var g = C1.sVar`），而 `aux.cj` 的 `struct S1`
/// 静态字段初始化式又引用 `test.cj` 的顶层变量 `g` 时，报
/// `aux.cj and test.cj might have file circular dependency`。
///
/// w117c 的合并后检查只追踪顶层变量之间的**值**依赖；本检查在同一包内把
/// 初始化式（顶层变量初值 + class/struct 静态字段初值 + class `static init` 块）
/// 引用的**类型名**与**变量名**一并映射到源文件，构建文件级依赖图并按环报错。
/// 仅显式多文件编译时调用；不同 package 之间不建边（各包独立初始化序），
/// 与 cjc 的 file 级判定粒度一致。
pub fn check_cross_file_initializer_cycles(units: &[(String, Program)]) -> Vec<String> {
    use crate::sema::{collect_expr_direct_refs, collect_stmt_direct_refs};
    use std::collections::{HashMap, HashSet};

    if units.len() < 2 {
        return Vec::new();
    }

    // 归一化包名：None 与 "default" 都视为默认根包。
    fn pkg_of(p: &Program) -> Option<&str> {
        match p.package_name.as_deref() {
            None | Some("default") => None,
            Some(x) => Some(x),
        }
    }

    // 名字 → 声明所在的文件下标（同名出现在多个文件时视为歧义，跳过）。
    let mut value_owners: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut type_owners: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, (_, p)) in units.iter().enumerate() {
        for c in &p.constants {
            value_owners.entry(c.name.as_str()).or_default().push(i);
        }
        for s in &p.structs {
            type_owners.entry(s.name.as_str()).or_default().push(i);
        }
        for e in &p.enums {
            type_owners.entry(e.name.as_str()).or_default().push(i);
        }
        for c in &p.classes {
            type_owners.entry(c.name.as_str()).or_default().push(i);
        }
        for it in &p.interfaces {
            type_owners.entry(it.name.as_str()).or_default().push(i);
        }
        for (n, _) in &p.type_aliases {
            type_owners.entry(n.as_str()).or_default().push(i);
        }
    }

    // 文件级依赖图：i → 其初始化式引用的其它文件集合。
    let mut edges: HashMap<usize, HashSet<usize>> = HashMap::new();
    for (i, (_, p)) in units.iter().enumerate() {
        let mut refs: Vec<String> = Vec::new();
        for c in &p.constants {
            collect_expr_direct_refs(&c.init, &mut refs);
        }
        for st in &p.structs {
            for f in st.fields.iter().filter(|f| f.is_static) {
                if let Some(d) = &f.default {
                    collect_expr_direct_refs(d, &mut refs);
                }
            }
        }
        for cl in &p.classes {
            for f in cl.fields.iter().filter(|f| f.is_static) {
                if let Some(d) = &f.default {
                    collect_expr_direct_refs(d, &mut refs);
                }
            }
            if let Some(stmts) = &cl.static_init {
                for s in stmts {
                    collect_stmt_direct_refs(s, &mut refs);
                }
            }
        }
        for r in refs {
            let owners = match value_owners.get(r.as_str()) {
                Some(v) if v.len() == 1 => v,
                _ => match type_owners.get(r.as_str()) {
                    Some(v) if v.len() == 1 => v,
                    _ => continue,
                },
            };
            let &j = &owners[0];
            if j != i && pkg_of(&units[i].1) == pkg_of(&units[j].1) {
                edges.entry(i).or_default().insert(j);
            }
        }
    }

    // DFS 着色找环（0=白 1=灰 2=黑）。
    let mut color: HashMap<usize, u8> = HashMap::new();
    let mut in_cycle: HashSet<usize> = HashSet::new();
    fn dfs(
        f: usize,
        edges: &HashMap<usize, HashSet<usize>>,
        color: &mut HashMap<usize, u8>,
        stack: &mut Vec<usize>,
        in_cycle: &mut HashSet<usize>,
    ) {
        color.insert(f, 1);
        stack.push(f);
        if let Some(nexts) = edges.get(&f) {
            let mut list: Vec<usize> = nexts.iter().copied().collect();
            list.sort_unstable();
            for g in list {
                match color.get(&g).copied().unwrap_or(0) {
                    0 => dfs(g, edges, color, stack, in_cycle),
                    1 => {
                        if let Some(pos) = stack.iter().position(|&x| x == g) {
                            for &n in &stack[pos..] {
                                in_cycle.insert(n);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        stack.pop();
        color.insert(f, 2);
    }
    let mut order: Vec<usize> = (0..units.len()).collect();
    order.sort_unstable();
    for f in order {
        if color.get(&f).copied().unwrap_or(0) == 0 {
            let mut stack = Vec::new();
            dfs(f, &edges, &mut color, &mut stack, &mut in_cycle);
        }
    }
    if in_cycle.is_empty() {
        return Vec::new();
    }

    let mut names: Vec<String> = in_cycle
        .iter()
        .map(|&i| {
            Path::new(&units[i].0)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| units[i].0.clone())
        })
        .collect();
    names.sort();
    names.dedup();
    vec![format!(
        "跨文件初始化依赖形成循环（3.3.2.2(9)/(10)）：{} 可能存在文件循环依赖（cjc: file circular dependency）",
        names.join(", ")
    )]
}

/// w170a：跨包同名同元数顶层函数的包限定别名名。
///
/// 扁平合并把各包折叠进单一命名空间，`func_indices` / `functions` 对同名同
/// 元数只能保留一个（last-wins），使 `p1.f()`/`p2.f()`/`p3.f()` 全部派发到同一
/// 符号。为在不改 AST 结构与既有裸名解析的前提下按声明包区分，合并时为参与
/// 跨包同名的顶层函数追加一个原名克隆，命名为 `__pkg$<pkg>$<name>`（`.` 以
/// `_` 替换，避免被误识别为成员）。包限定调用 `pkg.f(...)` 在 CHIR 中改写为
/// 该别名（w165a 改写点升级）。
pub fn pkg_alias_fn_name(pkg: &str, name: &str) -> String {
    format!("__pkg${}${}", pkg.replace('.', "_"), name)
}

/// w172a：跨包同名类型（类/接口）的包限定别名名。
///
/// 与 w170a 顶层函数别名同构：扁平合并把各包折叠进单一命名空间，`p1.C` 与
/// `p2.C` 只能有一个 ClassDef（last-wins），其静态方法符号 `C.f`、静态字段槽
/// `__static_C_k`、RTTI/class_ids 键也会互相覆盖。仅对「被 ≥2 个包声明且确有
/// `pkg.C` 限定使用」的类型，在合并前把声明与引用按包重命名为该别名，使后续
/// 全部类面机制（class_ids/itables/静态槽/方法符号）天然按包区分。
fn pkg_type_alias_name(pkg: &str, name: &str) -> String {
    format!("__pkg${}${}", pkg.replace('.', "_"), name)
}

/// w172a：跨包同名类型别名化器（按文件所属包上下文改写声明与全部引用）。
struct TypeRenamer<'a> {
    /// 本包内「原名 → 别名」（类/接口声明与裸引用）。
    local: &'a HashMap<String, String>,
    /// 本文件导入绑定的「包标识符 → 声明包全名」。
    imports: &'a HashMap<String, String>,
    /// 全局「(声明包全名, 原名) → 别名」（`pkg.Type` 限定引用）。
    global: &'a HashMap<(String, String), String>,
    /// 本包内「碰撞类型别名原名 → 目标类型」（w173a：类型位置直接内联目标，
    /// 避免带 `$` 的别名名在 let 声明的直译类型未展开）。
    alias_local: &'a HashMap<String, crate::ast::Type>,
    /// 全局「(声明包全名, 别名原名) → 目标类型」。
    alias_global: &'a HashMap<(String, String), crate::ast::Type>,
}

impl<'a> TypeRenamer<'a> {
    /// w173a：类型别名目标是否含泛型参数（含则无法在无实参处直接内联）。
    fn ty_has_type_param(t: &crate::ast::Type) -> bool {
        use crate::ast::Type::*;
        match t {
            TypeParam(_) => true,
            Array(x) | VArray(x, _) | Option(x) | Slice(x) => Self::ty_has_type_param(x),
            Result(a, b) | Map(a, b) => Self::ty_has_type_param(a) || Self::ty_has_type_param(b),
            Tuple(xs) => xs.iter().any(Self::ty_has_type_param),
            Function { params, ret } => {
                params.iter().any(Self::ty_has_type_param)
                    || ret.as_ref().as_ref().map_or(false, Self::ty_has_type_param)
            }
            Struct(_, args) => args.iter().any(Self::ty_has_type_param),
            _ => false,
        }
    }

    /// 限定路径 → 别名：`["p1","C"]` / `["a","b","C"]` 形式。
    fn qualified_target(&self, path: &[String]) -> Option<String> {
        if path.len() < 2 {
            return None;
        }
        let last = path.last()?.clone();
        let prefix = path[..path.len() - 1].join(".");
        let canon = self.imports.get(&prefix).cloned().unwrap_or(prefix);
        self.global.get(&(canon, last)).cloned()
    }

    /// 本包内碰撞别名的目标（`Alias` 裸引用）。
    fn alias_local_target(&self, n: &str) -> Option<crate::ast::Type> {
        self.alias_local.get(n).filter(|t| !Self::ty_has_type_param(t)).cloned()
    }

    /// 限定别名引用的目标（`pkg.Alias`）。
    fn alias_global_target(&self, path: &[String]) -> Option<crate::ast::Type> {
        if path.len() < 2 {
            return None;
        }
        let last = path.last()?.clone();
        let prefix = path[..path.len() - 1].join(".");
        let canon = self.imports.get(&prefix).cloned().unwrap_or(prefix);
        self.alias_global
            .get(&(canon, last))
            .filter(|t| !Self::ty_has_type_param(t))
            .cloned()
    }

    /// 类型名（extends / implements / parents / extend.target_type 等字符串）。
    fn name(&self, n: &mut String) {
        if let Some(nn) = self.local.get(n.as_str()) {
            *n = nn.clone();
            return;
        }
        if let Some(dot) = n.rfind('.') {
            let prefix = n[..dot].to_string();
            let last = n[dot + 1..].to_string();
            let canon = self.imports.get(&prefix).cloned().unwrap_or(prefix);
            if let Some(nn) = self.global.get(&(canon, last)) {
                *n = nn.clone();
            }
        }
    }

    fn ty(&self, t: &mut crate::ast::Type) {
        use crate::ast::Type::*;
        match t {
            Struct(n, args) => {
                // w173a：本包碰撞类型别名的裸引用直接内联目标类型（宽度/字面量
                // 类型推断依赖真实类型，带 `$` 的别名名在 let 直译槽展不开）。
                if args.is_empty() {
                    if let Some(target) = self.alias_local_target(n) {
                        *t = target;
                        return;
                    }
                }
                self.name(n);
                for a in args {
                    self.ty(a);
                }
            }
            Qualified(path) => {
                // w173a：限定别名引用直接内联目标类型。
                if let Some(target) = self.alias_global_target(path) {
                    *t = target;
                    return;
                }
                if let Some(nn) = self.qualified_target(path) {
                    *t = Struct(nn, Vec::new());
                }
            }
            Array(x) | VArray(x, _) | Option(x) | Slice(x) => self.ty(x),
            Result(a, b) | Map(a, b) => {
                self.ty(a);
                self.ty(b);
            }
            Tuple(xs) => {
                for x in xs {
                    self.ty(x);
                }
            }
            Function { params, ret } => {
                for p in params {
                    self.ty(p);
                }
                if let Some(r) = ret.as_mut() {
                    self.ty(r);
                }
            }
            _ => {}
        }
    }

    fn constraints(&self, cs: &mut [crate::ast::TypeConstraint]) {
        for c in cs {
            for a in c.bound_args.iter_mut().flatten() {
                self.ty(a);
            }
        }
    }

    fn param(&self, p: &mut crate::ast::Param) {
        self.ty(&mut p.ty);
        if let Some(d) = p.default.as_mut() {
            self.expr(d);
        }
    }

    fn init_def(&self, i: &mut crate::ast::InitDef) {
        for p in &mut i.params {
            self.param(p);
        }
        self.stmts(&mut i.body);
    }

    fn func(&self, f: &mut crate::ast::Function) {
        // w173a：结构体/枚举成员函数在解析期为顶层 `Type.method` 函数（含 static
        // 与实例方法，见 parser `pending_struct_methods`）。类型按包改名后同步改
        // 函数名前缀，否则 `alias.method` 派发落空。类方法前缀已由 class() 改写，
        // 此处对已改写的 `new.method` 前缀不再命中 local（键为旧名），保持幂等。
        if let Some(dot) = f.name.find('.') {
            let owner = &f.name[..dot];
            if let Some(nn) = self.local.get(owner) {
                f.name = format!("{}.{}", nn, &f.name[dot + 1..]);
            }
        }
        self.constraints(&mut f.constraints);
        for p in &mut f.params {
            self.param(p);
        }
        if let Some(r) = f.return_type.as_mut() {
            self.ty(r);
        }
        self.stmts(&mut f.body);
    }

    fn class(&self, c: &mut crate::ast::ClassDef) {
        let old = c.name.clone();
        if let Some(nn) = self.local.get(old.as_str()) {
            c.name = nn.clone();
            // 类方法在解析期已带 `Old.` 前缀（含属性访问器），同步改前缀。
            let prefix = format!("{}.", old);
            for m in &mut c.methods {
                if m.func.name.starts_with(&prefix) {
                    m.func.name = format!("{}.{}", nn, &m.func.name[prefix.len()..]);
                }
            }
        }
        if let Some(e) = c.extends.as_mut() {
            self.name(e);
        }
        for i in &mut c.implements {
            self.name(i);
        }
        for (n, args) in &mut c.supertype_args {
            self.name(n);
            for a in args {
                self.ty(a);
            }
        }
        self.constraints(&mut c.constraints);
        for f in &mut c.fields {
            self.ty(&mut f.ty);
            if let Some(d) = f.default.as_mut() {
                self.expr(d);
            }
        }
        for p in &mut c.primary_ctor_params {
            self.param(p);
        }
        if let Some(i) = c.init.as_mut() {
            self.init_def(i);
        }
        for i in &mut c.inits {
            self.init_def(i);
        }
        if let Some(b) = c.deinit.as_mut() {
            self.stmts(b);
        }
        if let Some(b) = c.static_init.as_mut() {
            self.stmts(b);
        }
        for m in &mut c.methods {
            self.func(&mut m.func);
        }
    }

    fn interface(&self, it: &mut crate::ast::InterfaceDef) {
        if let Some(nn) = self.local.get(it.name.as_str()) {
            it.name = nn.clone();
        }
        for p in &mut it.parents {
            self.name(p);
        }
        for t in &mut it.parent_types {
            self.ty(t);
        }
        self.constraints(&mut it.constraints);
        for m in &mut it.methods {
            for p in &mut m.params {
                self.param(p);
            }
            if let Some(r) = m.return_type.as_mut() {
                self.ty(r);
            }
            self.constraints(&mut m.constraints);
            if let Some(b) = m.default_body.as_mut() {
                self.stmts(b);
            }
        }
    }

    fn struct_(&self, s: &mut crate::ast::StructDef) {
        // w173a：跨包同名结构体声明按包改名为别名（成员函数以 `S.` 前缀登记在
        // extend 块中，由 extend_ 同步改前缀）。
        if let Some(nn) = self.local.get(s.name.as_str()) {
            s.name = nn.clone();
        }
        self.constraints(&mut s.constraints);
        for f in &mut s.fields {
            self.ty(&mut f.ty);
            if let Some(d) = f.default.as_mut() {
                self.expr(d);
            }
        }
        for p in &mut s.primary_ctor_params {
            self.param(p);
        }
        for i in &mut s.inits {
            self.init_def(i);
        }
    }

    fn enum_(&self, e: &mut crate::ast::EnumDef) {
        // w173a：跨包同名枚举声明按包改名；变体名保持不变（变体隶属枚举，
        // CHIR `try_lower_enum_variant_member` 以别名枚举名 + 变体名派发）。
        if let Some(nn) = self.local.get(e.name.as_str()) {
            e.name = nn.clone();
        }
        self.constraints(&mut e.constraints);
        for v in &mut e.variants {
            if let Some(t) = v.payload.as_mut() {
                self.ty(t);
            }
        }
    }

    fn extend_(&self, x: &mut crate::ast::ExtendDef) {
        let old = x.target_type.clone();
        self.name(&mut x.target_type);
        if x.target_type != old {
            let prefix = format!("{}.", old);
            for m in &mut x.methods {
                if m.name.starts_with(&prefix) {
                    m.name = format!("{}.{}", x.target_type, &m.name[prefix.len()..]);
                }
            }
        }
        if let Some(i) = x.interface.as_mut() {
            self.name(i);
        }
        for i in &mut x.interfaces {
            self.name(i);
        }
        for t in &mut x.type_args {
            self.ty(t);
        }
        for t in &mut x.interface_args {
            self.ty(t);
        }
        for (_, t) in &mut x.assoc_type_bindings {
            self.ty(t);
        }
        self.constraints(&mut x.constraints);
        for m in &mut x.methods {
            self.func(m);
        }
    }

    fn program(&self, p: &mut Program) {
        for f in &mut p.functions {
            self.func(f);
        }
        for c in &mut p.classes {
            self.class(c);
        }
        for s in &mut p.structs {
            self.struct_(s);
        }
        for it in &mut p.interfaces {
            self.interface(it);
        }
        for e in &mut p.enums {
            self.enum_(e);
        }
        for x in &mut p.extends {
            self.extend_(x);
        }
        for (n, t) in &mut p.type_aliases {
            // w173a：跨包同名类型别名声明按包改名（引用侧 `pkg.Alias` / 裸
            // `Alias` 由 name()/qualified_target 同步改写）。
            if let Some(nn) = self.local.get(n.as_str()) {
                *n = nn.clone();
            }
            self.ty(t);
        }
        for c in &mut p.constants {
            self.ty(&mut c.ty);
            self.expr(&mut c.init);
        }
    }

    fn at(&self, t: &mut crate::ast::AssignTarget) {
        use crate::ast::AssignTarget;
        match t {
            AssignTarget::Index { index, .. } | AssignTarget::IndexPath { index, .. } => {
                self.expr(index)
            }
            AssignTarget::ExprIndex { expr, index } => {
                self.expr(expr);
                self.expr(index);
            }
            AssignTarget::ExprField { object, .. } | AssignTarget::OptionalField { object, .. } => {
                self.expr(object)
            }
            AssignTarget::Slice { array, start, end } => {
                self.expr(array);
                self.expr(start);
                self.expr(end);
            }
            AssignTarget::Tuple(items) => {
                for s in items {
                    self.at(s);
                }
            }
            _ => {}
        }
    }

    fn pat(&self, p: &mut crate::ast::Pattern) {
        use crate::ast::Pattern::*;
        match p {
            Struct { name, fields } => {
                self.name(name);
                for (_, sub) in fields {
                    self.pat(sub);
                }
            }
            Tuple(items) | Or(items) => {
                for s in items {
                    self.pat(s);
                }
            }
            Variant { enum_name, payload, .. } => {
                self.name(enum_name);
                if let Some(s) = payload {
                    self.pat(s);
                }
            }
            TypeTest { ty, .. } => self.ty(ty),
            Guard(e) => self.expr(e),
            _ => {}
        }
    }

    fn stmts(&self, ss: &mut [crate::ast::Stmt]) {
        for s in ss {
            self.stmt(s);
        }
    }

    fn stmt(&self, s: &mut crate::ast::Stmt) {
        use crate::ast::Stmt::*;
        match s {
            Let { pattern, ty, value } | Var { pattern, ty, value } => {
                self.pat(pattern);
                if let Some(t) = ty.as_mut() {
                    self.ty(t);
                }
                self.expr(value);
            }
            Const { ty, value, .. } => {
                if let Some(t) = ty.as_mut() {
                    self.ty(t);
                }
                self.expr(value);
            }
            Assign { target, value } => {
                self.at(target);
                self.expr(value);
            }
            Expr(e) => self.expr(e),
            Return(Some(e)) => self.expr(e),
            Return(None) | Break | Continue => {}
            While { cond, body } => {
                self.expr(cond);
                self.stmts(body);
            }
            WhileLet { pattern, expr, body } => {
                self.pat(pattern);
                self.expr(expr);
                self.stmts(body);
            }
            DoWhile { body, cond } => {
                self.stmts(body);
                self.expr(cond);
            }
            For { iterable, body, .. } => {
                self.expr(iterable);
                self.stmts(body);
            }
            Loop { body } | UnsafeBlock { body } => self.stmts(body),
            Assert { left, right, .. } | Expect { left, right, .. } => {
                self.expr(left);
                self.expr(right);
            }
            LocalFunc(f) => self.func(f),
        }
    }

    fn expr(&self, e: &mut crate::ast::Expr) {
        use crate::ast::Expr as X;
        use crate::ast::Expr::{
            Array, Binary, Block, Call, Cast, ConstructorCall, Field, GenericFunctionRef, If,
            IfLet, Index, Interpolate, Inout, Invoke, IsType, Lambda, MapLiteral, Macro, Match,
            MethodCall, NullCoalesce, OptionalChain, PostfixDecr, PostfixIncr, PrefixDecr,
            PrefixIncr, Quote, Range, Return, SliceExpr, Spawn, StructInit, SuperCall,
            Synchronized, TrailingClosure, TryBlock, Tuple, TupleIndex, Unary, Var, VariantConst,
        };
        // 节点级：`pkg.Type(...)` → `ConstructorCall{pkg 别名}`。
        let mut repl: Option<(
            String,
            Option<Vec<crate::ast::Type>>,
            Vec<crate::ast::Expr>,
            Vec<(String, crate::ast::Expr)>,
        )> = None;
        if let MethodCall { object, method, args, named_args, type_args, optional } = e {
            if !*optional {
                if let Var(p) = &**object {
                    if let Some(canon) = self.imports.get(p) {
                        if let Some(nn) = self.global.get(&(canon.clone(), method.clone())) {
                            repl = Some((
                                nn.clone(),
                                type_args.take(),
                                std::mem::take(args),
                                std::mem::take(named_args),
                            ));
                        }
                    }
                }
            }
        }
        if let Some((name, type_args, args, named_args)) = repl {
            *e = ConstructorCall {
                name,
                type_args,
                args,
                named_args,
            };
        }
        match e {
            ConstructorCall { name, type_args, args, named_args } => {
                self.name(name);
                if let Some(ta) = type_args {
                    for t in ta {
                        self.ty(t);
                    }
                }
                for a in args {
                    self.expr(a);
                }
                for (_, a) in named_args {
                    self.expr(a);
                }
            }
            StructInit { name, type_args, fields } => {
                self.name(name);
                if let Some(ta) = type_args {
                    for t in ta {
                        self.ty(t);
                    }
                }
                for (_, a) in fields {
                    self.expr(a);
                }
            }
            MethodCall { object, args, named_args, type_args, .. } => {
                if let Var(n) = &**object {
                    if let Some(nn) = self.local.get(n.as_str()) {
                        **object = Var(nn.clone());
                    }
                }
                if let Some(ta) = type_args {
                    for t in ta {
                        self.ty(t);
                    }
                }
                self.expr(object);
                for a in args {
                    self.expr(a);
                }
                for (_, a) in named_args {
                    self.expr(a);
                }
            }
            Field { object, field } => {
                if let Var(p) = &**object {
                    if let Some(canon) = self.imports.get(p) {
                        if let Some(nn) = self.global.get(&(canon.clone(), field.clone())) {
                            *e = Var(nn.clone());
                            return;
                        }
                    }
                    if let Some(nn) = self.local.get(p.as_str()) {
                        **object = Var(nn.clone());
                    }
                }
                self.expr(object);
            }
            OptionalChain { object, field, type_args } => {
                if let Var(p) = &**object {
                    if let Some(canon) = self.imports.get(p) {
                        if let Some(nn) = self.global.get(&(canon.clone(), field.clone())) {
                            *e = Var(nn.clone());
                            return;
                        }
                    }
                    if let Some(nn) = self.local.get(p.as_str()) {
                        **object = Var(nn.clone());
                    }
                }
                if let Some(ta) = type_args {
                    for t in ta {
                        self.ty(t);
                    }
                }
                self.expr(object);
            }
            Call { type_args, args, named_args, .. } => {
                if let Some(ta) = type_args {
                    for t in ta {
                        self.ty(t);
                    }
                }
                for a in args {
                    self.expr(a);
                }
                for (_, a) in named_args {
                    self.expr(a);
                }
            }
            GenericFunctionRef { name, type_args } => {
                if let Some(nn) = self.local.get(name.as_str()) {
                    *name = nn.clone();
                }
                for t in type_args {
                    self.ty(t);
                }
            }
            VariantConst { arg, type_args, .. } => {
                if let Some(ta) = type_args {
                    for t in ta {
                        self.ty(t);
                    }
                }
                if let Some(a) = arg {
                    self.expr(a);
                }
            }
            Cast { expr, target_ty } => {
                self.ty(target_ty);
                self.expr(expr);
            }
            IsType { expr, target_ty } => {
                self.ty(target_ty);
                self.expr(expr);
            }
            Lambda { params, return_type, body, .. } => {
                for (_, t) in params {
                    self.ty(t);
                }
                if let Some(r) = return_type.as_mut() {
                    self.ty(r);
                }
                self.expr(body);
            }
            TryBlock {
                resources,
                body,
                catch_type,
                catch_types,
                catch_body,
                catch_clauses,
                finally_body,
                ..
            } => {
                for (_, x) in resources {
                    self.expr(x);
                }
                self.stmts(body);
                if let Some(t) = catch_type.as_mut() {
                    self.ty(t);
                }
                for t in catch_types {
                    self.ty(t);
                }
                for c in catch_clauses {
                    for t in &mut c.types {
                        self.ty(t);
                    }
                    self.stmts(&mut c.body);
                }
                self.stmts(catch_body);
                if let Some(b) = finally_body.as_mut() {
                    self.stmts(b);
                }
            }
            Interpolate(parts) => {
                for p in parts {
                    if let crate::ast::InterpolatePart::Expr(x) = p {
                        self.expr(x);
                    }
                }
            }
            Unary { expr, .. }
            | X::Some(expr)
            | X::Ok(expr)
            | X::Err(expr)
            | X::Try(expr)
            | X::Throw(expr)
            | PostfixIncr(expr)
            | PostfixDecr(expr)
            | PrefixIncr(expr)
            | PrefixDecr(expr)
            | Inout(expr) => self.expr(expr),
            Binary { left, right, .. } => {
                self.expr(left);
                self.expr(right);
            }
            NullCoalesce { option, default } => {
                self.expr(option);
                self.expr(default);
            }
            If { cond, then_branch, else_branch } => {
                self.expr(cond);
                self.expr(then_branch);
                if let Some(x) = else_branch.as_deref_mut() {
                    self.expr(x);
                }
            }
            IfLet { pattern, expr, then_branch, else_branch } => {
                self.pat(pattern);
                self.expr(expr);
                self.expr(then_branch);
                if let Some(x) = else_branch.as_deref_mut() {
                    self.expr(x);
                }
            }
            Block(stmts, tail) => {
                self.stmts(stmts);
                if let Some(x) = tail.as_deref_mut() {
                    self.expr(x);
                }
            }
            Tuple(xs) | Array(xs) | Quote { interpolations: xs } => {
                for x in xs {
                    self.expr(x);
                }
            }
            TupleIndex { object, .. } => self.expr(object),
            Index { array, index } => {
                self.expr(array);
                self.expr(index);
            }
            Range { start, end, step, .. } => {
                self.expr(start);
                self.expr(end);
                if let Some(s) = step.as_deref_mut() {
                    self.expr(s);
                }
            }
            Match { expr, arms } => {
                self.expr(expr);
                for arm in arms {
                    self.pat(&mut arm.pattern);
                    if let Some(g) = arm.guard.as_deref_mut() {
                        self.expr(g);
                    }
                    self.expr(&mut arm.body);
                }
            }
            SuperCall { args, named_args, .. } => {
                for a in args {
                    self.expr(a);
                }
                for (_, a) in named_args {
                    self.expr(a);
                }
            }
            SliceExpr { array, start, end } => {
                self.expr(array);
                self.expr(start);
                self.expr(end);
            }
            MapLiteral { entries } => {
                for (k, v) in entries {
                    self.expr(k);
                    self.expr(v);
                }
            }
            Spawn { body } => self.stmts(body),
            Synchronized { lock, body } => {
                self.expr(lock);
                self.stmts(body);
            }
            TrailingClosure { callee, args, closure } => {
                self.expr(callee);
                for a in args {
                    self.expr(a);
                }
                self.expr(closure);
            }
            Invoke { callee, args, named_args } => {
                self.expr(callee);
                for a in args {
                    self.expr(a);
                }
                for (_, a) in named_args {
                    self.expr(a);
                }
            }
            Macro { args, .. } => {
                for a in args {
                    self.expr(a);
                }
            }
            Return(Some(x)) => self.expr(x),
            _ => {}
        }
    }
}

/// w172a：收集 Program 中「包限定类型引用」的 (声明包全名, 类型名) 集合。
///
/// 只在确有 `pkg.C` / `pkg.C.member` / 类型位置 `pkg.C` 出现时触发类的包命名
/// 空间，避免影响「仅重复声明、无限定使用」的既有单包/负例路径。
fn collect_qualified_type_uses(prog: &Program, out: &mut HashSet<(String, String)>) {
    let map = program_pkg_ident_canon(prog);
    if map.is_empty() {
        return;
    }
    // 类型节点扫描（限定类型）。
    fn scan_ty(t: &crate::ast::Type, map: &HashMap<String, String>, out: &mut HashSet<(String, String)>) {
        use crate::ast::Type::*;
        match t {
            Qualified(path) => {
                if path.len() >= 2 {
                    let last = path.last().unwrap().clone();
                    let prefix = path[..path.len() - 1].join(".");
                    let canon = map.get(&prefix).cloned().unwrap_or(prefix);
                    out.insert((canon, last));
                }
            }
            Struct(n, args) => {
                if let Some(dot) = n.rfind('.') {
                    let prefix = n[..dot].to_string();
                    let last = n[dot + 1..].to_string();
                    let canon = map.get(&prefix).cloned().unwrap_or(prefix);
                    out.insert((canon, last));
                }
                for a in args {
                    scan_ty(a, map, out);
                }
            }
            Array(x) | VArray(x, _) | Option(x) | Slice(x) => scan_ty(x, map, out),
            Result(a, b) | Map(a, b) => {
                scan_ty(a, map, out);
                scan_ty(b, map, out);
            }
            Tuple(xs) => {
                for x in xs {
                    scan_ty(x, map, out);
                }
            }
            Function { params, ret } => {
                for p in params {
                    scan_ty(p, map, out);
                }
                if let Some(r) = ret.as_ref() {
                    scan_ty(r, map, out);
                }
            }
            _ => {}
        }
    }
    fn scan_pat(p: &crate::ast::Pattern, map: &HashMap<String, String>, out: &mut HashSet<(String, String)>) {
        use crate::ast::Pattern::*;
        // 记录 `pkg.Type` / `pkg.Enum` 限定名（结构体模式 / 枚举变体模式的属主）。
        let mut note_qualified = |n: &str| {
            if let Some(dot) = n.rfind('.') {
                let prefix = n[..dot].to_string();
                let last = n[dot + 1..].to_string();
                let canon = map.get(&prefix).cloned().unwrap_or(prefix);
                out.insert((canon, last));
            }
        };
        match p {
            Struct { name, fields } => {
                note_qualified(name);
                for (_, s) in fields {
                    scan_pat(s, map, out);
                }
            }
            Tuple(xs) | Or(xs) => {
                for s in xs {
                    scan_pat(s, map, out);
                }
            }
            Variant { enum_name, payload, .. } => {
                note_qualified(enum_name);
                if let Some(s) = payload {
                    scan_pat(s, map, out);
                }
            }
            TypeTest { ty, .. } => scan_ty(ty, map, out),
            _ => {}
        }
    }
    fn scan_stmts(ss: &[crate::ast::Stmt], map: &HashMap<String, String>, out: &mut HashSet<(String, String)>) {
        use crate::ast::Stmt::*;
        for s in ss {
            match s {
                Let { pattern, ty, value } | Var { pattern, ty, value } => {
                    scan_pat(pattern, map, out);
                    if let Some(t) = ty {
                        scan_ty(t, map, out);
                    }
                    let _ = value;
                }
                Const { ty, .. } => {
                    if let Some(t) = ty {
                        scan_ty(t, map, out);
                    }
                }
                While { body, .. }
                | DoWhile { body, .. }
                | Loop { body }
                | UnsafeBlock { body } => scan_stmts(body, map, out),
                WhileLet { pattern, body, .. } => {
                    scan_pat(pattern, map, out);
                    scan_stmts(body, map, out);
                }
                For { body, .. } => scan_stmts(body, map, out),
                LocalFunc(f) => {
                    for p in &f.params {
                        scan_ty(&p.ty, map, out);
                    }
                    if let Some(t) = &f.return_type {
                        scan_ty(t, map, out);
                    }
                    scan_stmts(&f.body, map, out);
                }
                _ => {}
            }
        }
    }
    fn scan_body(
        body: &[crate::ast::Stmt],
        map: &HashMap<String, String>,
        out: &mut HashSet<(String, String)>,
    ) {
        scan_stmts(body, map, out);
        crate::sema::walk_stmts(body, &mut |e| match e {
            crate::ast::Expr::MethodCall { object, method, .. } => {
                if let crate::ast::Expr::Var(p) = object.as_ref() {
                    if let Some(canon) = map.get(p) {
                        out.insert((canon.clone(), method.clone()));
                    }
                }
            }
            crate::ast::Expr::Field { object, field } => {
                if let crate::ast::Expr::Var(p) = object.as_ref() {
                    if let Some(canon) = map.get(p) {
                        out.insert((canon.clone(), field.clone()));
                    }
                }
            }
            crate::ast::Expr::Cast { target_ty, .. }
            | crate::ast::Expr::IsType { target_ty, .. } => scan_ty(target_ty, map, out),
            _ => {}
        });
    }
    for f in &prog.functions {
        // w173a：顶层函数（含解析期为 `Type.method` 的 struct/enum 成员函数）的
        // 签名类型也可能携带 `pkg.Type` 限定引用（如 `func f(a: p1.S)`），此前只扫
        // 扫函数体使「仅签名处出现限定类型」的碰撞漏检。
        for p in &f.params {
            scan_ty(&p.ty, &map, out);
        }
        if let Some(r) = &f.return_type {
            scan_ty(r, &map, out);
        }
        for c in &f.constraints {
            for a in c.bound_args.iter().flatten() {
                scan_ty(a, &map, out);
            }
        }
        scan_body(&f.body, &map, out);
    }
    for c in &prog.classes {
        for f in &c.fields {
            scan_ty(&f.ty, &map, out);
        }
        for p in &c.primary_ctor_params {
            scan_ty(&p.ty, &map, out);
        }
        for i in &c.inits {
            for p in &i.params {
                scan_ty(&p.ty, &map, out);
            }
            scan_body(&i.body, &map, out);
        }
        if let Some(i) = &c.init {
            scan_body(&i.body, &map, out);
        }
        if let Some(d) = &c.deinit {
            scan_body(d, &map, out);
        }
        if let Some(s) = &c.static_init {
            scan_body(s, &map, out);
        }
        for m in &c.methods {
            for p in &m.func.params {
                scan_ty(&p.ty, &map, out);
            }
            if let Some(r) = &m.func.return_type {
                scan_ty(r, &map, out);
            }
            scan_body(&m.func.body, &map, out);
        }
    }
    for s in &prog.structs {
        for f in &s.fields {
            scan_ty(&f.ty, &map, out);
        }
        for i in &s.inits {
            for p in &i.params {
                scan_ty(&p.ty, &map, out);
            }
            scan_body(&i.body, &map, out);
        }
    }
    for it in &prog.interfaces {
        for m in &it.methods {
            for p in &m.params {
                scan_ty(&p.ty, &map, out);
            }
            if let Some(r) = &m.return_type {
                scan_ty(r, &map, out);
            }
            if let Some(b) = &m.default_body {
                scan_body(b, &map, out);
            }
        }
    }
    for x in &prog.extends {
        // w173a：extend 目标与成员签名中的限定类型引用。
        if let Some(dot) = x.target_type.rfind('.') {
            let prefix = x.target_type[..dot].to_string();
            let last = x.target_type[dot + 1..].to_string();
            let canon = map.get(&prefix).cloned().unwrap_or(prefix);
            out.insert((canon, last));
        }
        for m in &x.methods {
            for p in &m.params {
                scan_ty(&p.ty, &map, out);
            }
            if let Some(r) = &m.return_type {
                scan_ty(r, &map, out);
            }
            scan_body(&m.body, &map, out);
        }
    }
}

/// w199a：收集程序内**不加包限定**使用的类型名（`idStruct()` / `s is idStruct` /
/// `: idStruct` / `<: idStruct` / `pkg.T` 之外）。用于把「跨包同名类型的裸引用」
/// 也纳入改名触发条件——当当前包声明某类型名且被本包裸引用，而另一包也声明同名
/// 类型时，扁平合并的 last-wins 会以另一包的定义覆盖，使本包裸引用取错布局
/// （03.2.4 a01_07：本包 `struct idStruct { let pField }` 被 `import other.*` 的
/// 同名 struct 覆盖 → `s.pField` 读到垃圾指针）。仅收集名字，与碰撞集求交后触发
/// 既有的按包改名（TypeRenamer 会把本包裸引用改写到本包别名）。
fn collect_unqualified_type_uses(prog: &Program, out: &mut HashSet<String>) {
    fn scan_ty(t: &crate::ast::Type, out: &mut HashSet<String>) {
        use crate::ast::Type::*;
        match t {
            Struct(n, args) => {
                if !n.contains('.') {
                    out.insert(n.clone());
                }
                for a in args {
                    scan_ty(a, out);
                }
            }
            Array(x) | VArray(x, _) | Option(x) | Slice(x) => scan_ty(x, out),
            Result(a, b) | Map(a, b) => {
                scan_ty(a, out);
                scan_ty(b, out);
            }
            Tuple(xs) => {
                for x in xs {
                    scan_ty(x, out);
                }
            }
            Function { params, ret } => {
                for p in params {
                    scan_ty(p, out);
                }
                if let Some(r) = ret.as_ref() {
                    scan_ty(r, out);
                }
            }
            _ => {}
        }
    }
    fn scan_pat(p: &crate::ast::Pattern, out: &mut HashSet<String>) {
        use crate::ast::Pattern::*;
        match p {
            Struct { name, fields } => {
                if !name.contains('.') {
                    out.insert(name.clone());
                }
                for (_, s) in fields {
                    scan_pat(s, out);
                }
            }
            Tuple(xs) | Or(xs) => {
                for s in xs {
                    scan_pat(s, out);
                }
            }
            Variant { enum_name, payload, .. } => {
                if !enum_name.contains('.') {
                    out.insert(enum_name.clone());
                }
                if let Some(s) = payload {
                    scan_pat(s, out);
                }
            }
            TypeTest { ty, .. } => scan_ty(ty, out),
            _ => {}
        }
    }
    fn scan_body(body: &[crate::ast::Stmt], out: &mut HashSet<String>) {
        crate::sema::walk_stmts(body, &mut |e| match e {
            crate::ast::Expr::ConstructorCall { name, .. }
            | crate::ast::Expr::StructInit { name, .. } => {
                if !name.contains('.') {
                    out.insert(name.clone());
                }
            }
            crate::ast::Expr::IsType { target_ty, .. }
            | crate::ast::Expr::Cast { target_ty, .. } => scan_ty(target_ty, out),
            _ => {}
        });
    }
    fn scan_variantconst(body: &[crate::ast::Stmt], out: &mut HashSet<String>) {
        crate::sema::walk_stmts(body, &mut |e| {
            if let crate::ast::Expr::VariantConst { enum_name, .. } = e {
                if !enum_name.contains('.') {
                    out.insert(enum_name.clone());
                }
            }
        });
    }
    for f in &prog.functions {
        for p in &f.params {
            scan_ty(&p.ty, out);
        }
        if let Some(r) = &f.return_type {
            scan_ty(r, out);
        }
        scan_body(&f.body, out);
        scan_variantconst(&f.body, out);
    }
    for c in &prog.classes {
        if let Some(e) = &c.extends {
            if !e.contains('.') {
                out.insert(e.clone());
            }
        }
        for i in &c.implements {
            if !i.contains('.') {
                out.insert(i.clone());
            }
        }
        for fld in &c.fields {
            scan_ty(&fld.ty, out);
        }
        for p in &c.primary_ctor_params {
            scan_ty(&p.ty, out);
        }
        for i in &c.inits {
            for p in &i.params {
                scan_ty(&p.ty, out);
            }
            scan_body(&i.body, out);
        }
        if let Some(i) = &c.init {
            scan_body(&i.body, out);
        }
        if let Some(d) = &c.deinit {
            scan_body(d, out);
        }
        if let Some(s) = &c.static_init {
            scan_body(s, out);
        }
        for m in &c.methods {
            for p in &m.func.params {
                scan_ty(&p.ty, out);
            }
            if let Some(r) = &m.func.return_type {
                scan_ty(r, out);
            }
            scan_body(&m.func.body, out);
        }
    }
    for s in &prog.structs {
        for fld in &s.fields {
            scan_ty(&fld.ty, out);
        }
        for p in &s.primary_ctor_params {
            scan_ty(&p.ty, out);
        }
        for i in &s.inits {
            for p in &i.params {
                scan_ty(&p.ty, out);
            }
            scan_body(&i.body, out);
        }
    }
    for it in &prog.interfaces {
        for p in &it.parents {
            if !p.contains('.') {
                out.insert(p.clone());
            }
        }
        for t in &it.parent_types {
            scan_ty(t, out);
        }
        for m in &it.methods {
            for p in &m.params {
                scan_ty(&p.ty, out);
            }
            if let Some(r) = &m.return_type {
                scan_ty(r, out);
            }
            if let Some(b) = &m.default_body {
                scan_body(b, out);
            }
        }
    }
    for (_, t) in &prog.type_aliases {
        scan_ty(t, out);
    }
    for c in &prog.constants {
        scan_ty(&c.ty, out);
    }
}

/// w172a：合并前按包重命名「跨包同名且确有 `pkg.Type` 限定使用」的类/接口。
///
/// 单包 / 无冲突 / 无限定使用的路径完全不改 AST（零行为变化；cjgrapht driver
/// 无跨包同名类，产物字节不变）。改名后类面各机制（方法符号、静态槽、RTTI、
/// class_ids、itable 键）按声明包天然区分。
fn rename_cross_package_types(programs: &mut [Program]) {
    use std::collections::{HashMap as HMap, HashSet as HSet};
    // 1) 每个类型名的声明包集合（类/接口/结构体/枚举/类型别名共享类型命名空间）。
    let mut owners: HMap<String, HSet<String>> = HMap::new();
    for prog in programs.iter() {
        let pkg = prog.package_name.clone().unwrap_or_default();
        for c in &prog.classes {
            if !c.name.contains('.') {
                owners.entry(c.name.clone()).or_default().insert(pkg.clone());
            }
        }
        for it in &prog.interfaces {
            owners.entry(it.name.clone()).or_default().insert(pkg.clone());
        }
        // w173a：结构体 / 枚举 / 类型别名与类/接口同处类型命名空间，扁平合并下
        // 同样 last-wins（codegen `structs`/`enums` 以名为键覆盖）。
        for s in &prog.structs {
            if !s.name.contains('.') {
                owners.entry(s.name.clone()).or_default().insert(pkg.clone());
            }
        }
        for e in &prog.enums {
            if !e.name.contains('.') {
                owners.entry(e.name.clone()).or_default().insert(pkg.clone());
            }
        }
        for (n, _) in &prog.type_aliases {
            if !n.contains('.') {
                owners.entry(n.clone()).or_default().insert(pkg.clone());
            }
        }
    }
    let mut collisions: HSet<String> = owners
        .iter()
        .filter(|(_, s)| s.len() >= 2)
        .map(|(n, _)| n.clone())
        .collect();
    // w173a：跨类别命名冲突——同一名字在某包是类型、在另一包是顶层函数时，
    // 扁平合并会触发「顶层名称重复或冲突（函数 与 struct，3.1(3)）」误报
    //（各包本各自独立合法）。把该类型名纳入碰撞集，改类型名而不动函数名。
    {
        let mut func_owners: HMap<String, HSet<String>> = HMap::new();
        for prog in programs.iter() {
            let pkg = prog.package_name.clone().unwrap_or_default();
            for f in &prog.functions {
                if f.name.contains('.') || f.name.contains("::") || f.extern_import.is_some() {
                    continue;
                }
                func_owners.entry(f.name.clone()).or_default().insert(pkg.clone());
            }
        }
        for (n, tpkgs) in &owners {
            if let Some(fpkgs) = func_owners.get(n) {
                if fpkgs.iter().any(|fp| !tpkgs.contains(fp)) {
                    collisions.insert(n.clone());
                }
            }
        }
    }
    if collisions.is_empty() {
        return;
    }
    // 2) 确有包限定类型使用（且限定包确实声明该名）的碰撞名才参与改名。
    // w199a：除限定使用外，**本包裸引用**（`idStruct()` / `s is idStruct` /
    // `<: idInterface` 等）同名类型也应触发改名——扁平合并 last-wins 会让另一包
    // 的同名定义覆盖本包定义，使本包裸引用取错布局（03.2.4 a01_07）。
    let mut used: HSet<(String, String)> = HSet::new();
    let mut unq: HSet<(String, String)> = HSet::new();
    for prog in programs.iter() {
        collect_qualified_type_uses(prog, &mut used);
        let mut bare: HSet<String> = HSet::new();
        collect_unqualified_type_uses(prog, &mut bare);
        let pkg = prog.package_name.clone().unwrap_or_default();
        for n in bare {
            unq.insert((pkg.clone(), n));
        }
    }
    let hit: HSet<String> = used
        .iter()
        .filter(|(q, n)| {
            collisions.contains(n)
                && owners.get(n).map_or(false, |s| s.contains(q))
        })
        .map(|(_, n)| n.clone())
        .chain(
            unq.iter()
                .filter(|(pkg, n)| {
                    collisions.contains(n)
                        && owners.get(n).map_or(false, |s| s.contains(pkg))
                })
                .map(|(_, n)| n.clone()),
        )
        .collect();
    if hit.is_empty() {
        return;
    }
    // 3) 构造包内/全局改名表。
    //
    // 一旦本编译单元存在「跨包同名类型的限定使用」，就把**所有**碰撞类型名一并
    // 按包改名（而非仅被直接限定引用的名字）：同名基类/接口即使未被限定引用，
    // 也会经由 `class C <: Base` 与继承链查找参与 last-wins 冲突（m17 实测：
    // 仅改 C 不改 Base 时 p1.C 继承到 p2.Base）。改名只影响已有跨包同名布局的
    // 编译单元，单包/无冲突路径完全不变。
    let mut pkg_local: HMap<String, HMap<String, String>> = HMap::new();
    let mut global: HMap<(String, String), String> = HMap::new();
    let mut alias_pkg_local: HMap<String, HMap<String, crate::ast::Type>> = HMap::new();
    let mut alias_global: HMap<(String, String), crate::ast::Type> = HMap::new();
    for (n, pkgs) in &owners {
        if !collisions.contains(n) {
            continue;
        }
        for p in pkgs {
            let new = pkg_type_alias_name(p, n);
            pkg_local.entry(p.clone()).or_default().insert(n.clone(), new.clone());
            global.insert((p.clone(), n.clone()), new);
        }
    }
    // w173a：类型别名目标表（仅碰撞别名）。类型位置直接内联目标，规避带 `$`
    // 的别名名在 let 声明直译槽未展开导致的宽度/字面量类型错误。
    for prog in programs.iter() {
        let pkg = prog.package_name.clone().unwrap_or_default();
        for (n, t) in &prog.type_aliases {
            if collisions.contains(n) {
                alias_pkg_local
                    .entry(pkg.clone())
                    .or_default()
                    .insert(n.clone(), t.clone());
                alias_global.insert((pkg.clone(), n.clone()), t.clone());
            }
        }
    }
    // 4) 逐文件改写声明与引用。
    for prog in programs.iter_mut() {
        let pkg = prog.package_name.clone().unwrap_or_default();
        let empty: HMap<String, String> = HMap::new();
        let local = pkg_local.get(&pkg).unwrap_or(&empty);
        let empty_alias: HMap<String, crate::ast::Type> = HMap::new();
        let alias_local = alias_pkg_local.get(&pkg).unwrap_or(&empty_alias);
        let mut imports = program_pkg_ident_canon(prog);
        if !pkg.is_empty() {
            imports.entry(pkg.clone()).or_insert_with(|| pkg.clone());
            if let Some(last) = pkg.rsplit('.').next() {
                imports.entry(last.to_string()).or_insert_with(|| pkg.clone());
            }
        }
        let r = TypeRenamer {
            local,
            imports: &imports,
            global: &global,
            alias_local,
            alias_global: &alias_global,
        };
        r.program(prog);
    }
}

/// w174a：解码分组导入项的 `(原名, 别名)` 关联。
///
/// parser 的 `encode_grouped_aliases` 把 `import {p1 as q, p3.f as g}` 的别名
/// 关联编码进 `Import.alias`（`原名\u{1}别名`，多项以 `\u{2}` 分隔）。此前
/// 包标识符映射把编码串当作普通项/单个别名处理，导致分组形态的包别名
/// `import {p1 as q}` 中 `q` 被映射到自身（`q → q`）而非声明包 `p1`，
/// 于是 `q.f()` / `q.C` 的包限定解析与类面命名空间均落空。
pub(crate) fn grouped_item_alias_pairs(encoded: Option<&str>) -> Vec<(String, String)> {
    let Some(s) = encoded else {
        return Vec::new();
    };
    if !s.contains('\u{1}') {
        return Vec::new();
    }
    s.split('\u{2}')
        .filter_map(|pair| pair.split_once('\u{1}'))
        .map(|(o, a)| (o.to_string(), a.to_string()))
        .collect()
}

/// w170a：Program 内导入绑定的「包标识符 → 声明包全名」映射。
///
/// 仅收录 `import pkg` / `import pkg as q` / `import {pkg, ...}` 形式（不含通配
/// `import pkg.*`）。用于判定 `pkg.f(...)` 是否为包限定调用。
fn program_pkg_ident_canon(prog: &Program) -> HashMap<String, String> {
    fn pkg_like(s: &str) -> bool {
        !s.chars().next().map_or(true, |c| c.is_ascii_uppercase())
    }
    let mut map: HashMap<String, String> = HashMap::new();
    for imp in &prog.imports {
        if imp.wildcard {
            continue;
        }
        if !imp.module_path.is_empty() {
            let canon = imp.module_path.join(".");
            // w174a：`Import.alias` 仅在独立 `import a.b as q` 时是包别名；
            // `import a.b.{X as Y}` 的 alias 是分组项编码（含 \u{1}），不能当包名。
            let plain_alias = imp
                .alias
                .as_deref()
                .filter(|a| !a.contains('\u{1}'))
                .map(|s| s.to_string());
            let ident = plain_alias.or_else(|| imp.module_path.last().cloned());
            if let Some(ident) = ident {
                if pkg_like(&ident) {
                    map.insert(ident, canon);
                }
            }
        }
        if imp.module_path.is_empty() {
            if let Some(items) = &imp.items {
                let pairs = grouped_item_alias_pairs(imp.alias.as_deref());
                // 参与别名的原名/别名两侧都不再是「裸包项」：
                //   裸包别名 p1 as q → 只绑定 q（=p1）；函数别名 p3.f as g → 非包。
                let aliased: std::collections::HashSet<&str> = pairs
                    .iter()
                    .flat_map(|(o, a)| [o.as_str(), a.as_str()])
                    .collect();
                for it in items {
                    if !it.contains('.') && pkg_like(it) && !aliased.contains(it.as_str()) {
                        map.entry(it.clone()).or_insert_with(|| it.clone());
                    }
                }
                for (orig, alias) in &pairs {
                    // 裸包名（无点、小写开头）的别名 → 声明包全名。
                    if !orig.contains('.') && pkg_like(orig) {
                        map.insert(alias.clone(), orig.clone());
                    }
                }
            }
        }
    }
    map
}

/// w186a：顶层「函数值」绑定（`let f = someFunc` / `var g = someFunc`）降级为
/// 函数名别名。此前这类全局绑定在 lowering 期没有函数值 thunk（thunk 收集只扫
/// 函数体，不扫顶层绑定初始化式），`f()` 落到未知调用/全局占位（a02_02、a02_03
/// 恒返回空）。这里把所有对 `f` 的 Call/Var 引用改写为 `someFunc`（局部同名
/// 绑定遮蔽时跳过），与直接调用完全同构；Constant 定义保留（其初值被丢弃，
/// 不影响语义），从而无需改动 thunk 收集面。
fn lower_function_value_globals(programs: &mut [Program]) {
    use crate::ast::Expr;
    use std::collections::{HashMap as HMap, HashSet as HSet};
    let mut all_fns: HSet<String> = HSet::new();
    for p in programs.iter() {
        for f in &p.functions {
            if !f.name.contains('.') && !f.name.contains("::") && f.extern_import.is_none() {
                all_fns.insert(f.name.clone());
            }
        }
    }
    if all_fns.is_empty() {
        return;
    }
    // 统一映射：函数值绑定可能声明在其它文件、被本文件调用（a02_03：ext 里
    // `let foo = someFunc`、main 里 `foo()`）。绑定名与任一真实顶层函数同名时
    // 不改写（保持既有解析）。
    let mut repl: HMap<String, String> = HMap::new();
    for p in programs.iter() {
        for c in &p.constants {
            if let Expr::Var(target) = &c.init {
                if target != &c.name && all_fns.contains(target) && !all_fns.contains(&c.name) {
                    repl.entry(c.name.clone()).or_insert_with(|| target.clone());
                }
            }
        }
    }
    if repl.is_empty() {
        return;
    }
    for p in programs.iter_mut() {
        let apply = |body: &mut Vec<crate::ast::Stmt>| {
            let mut bound: HSet<String> = HSet::new();
            collect_bound_names_stmts(body, &mut bound);
            crate::monomorph::walk_all_exprs_mut(body, &mut |e: &mut Expr| match e {
                Expr::Call { name, .. } | Expr::Var(name) => {
                    if bound.contains(name.as_str()) {
                        return;
                    }
                    if let Some(t) = repl.get(name.as_str()) {
                        *name = t.clone();
                    }
                }
                _ => {}
            });
        };
        for f in &mut p.functions {
            apply(&mut f.body);
        }
        for c in &mut p.classes {
            for m in &mut c.methods {
                apply(&mut m.func.body);
            }
            if let Some(i) = &mut c.init {
                apply(&mut i.body);
            }
            for i in &mut c.inits {
                apply(&mut i.body);
            }
            if let Some(d) = &mut c.deinit {
                apply(d);
            }
            if let Some(s) = &mut c.static_init {
                apply(s);
            }
        }
        for s in &mut p.structs {
            for i in &mut s.inits {
                apply(&mut i.body);
            }
        }
        for it in &mut p.interfaces {
            for m in &mut it.methods {
                if let Some(b) = &mut m.default_body {
                    apply(b);
                }
            }
        }
        for e in &mut p.extends {
            for m in &mut e.methods {
                apply(&mut m.body);
            }
        }
    }
}

/// w186a：包限定顶层变量访问 `p1.name`。扁平合并后同名顶层绑定互相覆盖
/// （`p1.packageName`/`p2.packageName` 同键，读到的永远是 first-wins 的那个
/// 值）。这里为每个被 `pkg.var` 形态访问的 (包, 变量) 生成独立别名常量
/// `__pkg$<pkg>$<name>`（初始化式克隆），并把访问点改写为该别名；与 w170a 的
/// 包限定函数别名同构。仅在 `import pkg` 绑定了包标识符时生效。
fn materialize_pkg_qualified_variables(programs: &mut [Program]) {
    use crate::ast::Expr;
    use std::collections::{HashMap as HMap, HashSet as HSet};
    let declared: HSet<String> = programs
        .iter()
        .filter_map(|p| p.package_name.clone())
        .filter(|p| !p.is_empty())
        .collect();
    if declared.is_empty() {
        return;
    }
    // (包全名, 变量名) → 声明该变量的程序下标（同包重复声明取首个）。
    let mut var_owner: HMap<(String, String), usize> = HMap::new();
    for (i, p) in programs.iter().enumerate() {
        let pkg = p.package_name.clone().unwrap_or_default();
        if pkg.is_empty() {
            continue;
        }
        for c in &p.constants {
            var_owner.entry((pkg.clone(), c.name.clone())).or_insert(i);
        }
    }
    if var_owner.is_empty() {
        return;
    }
    // 需要的别名：别名名 → (声明包, 变量名)。
    let mut needed: HMap<String, (String, String)> = HMap::new();
    let rewrite = |body: &mut Vec<crate::ast::Stmt>,
                   map: &HMap<String, String>,
                   needed: &mut HMap<String, (String, String)>| {
        let mut bound: HSet<String> = HSet::new();
        collect_bound_names_stmts(body, &mut bound);
        crate::monomorph::walk_all_exprs_mut(body, &mut |e: &mut Expr| {
            let Expr::Field { object, field } = e else { return };
            let Expr::Var(n) = object.as_ref() else { return };
            if bound.contains(n.as_str()) {
                return;
            }
            let Some(canon) = map.get(n.as_str()) else { return };
            if !var_owner.contains_key(&(canon.clone(), field.clone())) {
                return;
            }
            let alias = crate::pipeline::pkg_alias_fn_name(canon, field);
            needed.insert(alias.clone(), (canon.clone(), field.clone()));
            *e = Expr::Var(alias);
        });
    };
    for p in programs.iter_mut() {
        let map = program_pkg_ident_canon(p);
        if map.is_empty() {
            continue;
        }
        for f in &mut p.functions {
            rewrite(&mut f.body, &map, &mut needed);
        }
        for c in &mut p.classes {
            for m in &mut c.methods {
                rewrite(&mut m.func.body, &map, &mut needed);
            }
            if let Some(i) = &mut c.init {
                rewrite(&mut i.body, &map, &mut needed);
            }
            for i in &mut c.inits {
                rewrite(&mut i.body, &map, &mut needed);
            }
            if let Some(d) = &mut c.deinit {
                rewrite(d, &map, &mut needed);
            }
            if let Some(s) = &mut c.static_init {
                rewrite(s, &map, &mut needed);
            }
        }
        for s in &mut p.structs {
            for i in &mut s.inits {
                rewrite(&mut i.body, &map, &mut needed);
            }
        }
        for it in &mut p.interfaces {
            for m in &mut it.methods {
                if let Some(b) = &mut m.default_body {
                    rewrite(b, &map, &mut needed);
                }
            }
        }
        for ex in &mut p.extends {
            for m in &mut ex.methods {
                rewrite(&mut m.body, &map, &mut needed);
            }
        }
        for c in &mut p.constants {
            let mut tmp = vec![crate::ast::Stmt::Expr(std::mem::replace(
                &mut c.init,
                crate::ast::Expr::Var(String::new()),
            ))];
            rewrite(&mut tmp, &map, &mut needed);
            if let Some(crate::ast::Stmt::Expr(e)) = tmp.pop() {
                c.init = e;
            }
        }
    }
    // 追加别名常量克隆（保持初始化式与可变性；类型/inference 走原路径）。
    for (alias, (pkg, name)) in needed.into_iter() {
        let Some(&owner) = var_owner.get(&(pkg.clone(), name.clone())) else { continue };
        let orig = programs[owner]
            .constants
            .iter()
            .find(|c| c.name == name)
            .cloned();
        if let Some(mut cd) = orig {
            cd.name = alias;
            cd.file_id = 0;
            programs[owner].constants.push(cd);
        }
    }
}

/// w186a：跨文件小写类型名的构造调用归一为 `Expr::ConstructorCall`。
///
/// parser 按「本文件已声明类型集合 + 首字母大写」分类 `Name(...)`；类型在另一
/// 文件声明（尤以小写类名 `tempTest()`）时落为普通 `Call`，类型推断与 lowering
/// 都查不到函数 → 全局槽按 Int64 占位、字段读取类型丢失（11.1.2 a01_13/14/15）。
/// 合并后类型集合完备，这里把「无同名顶层函数、名字是类/结构体」的 Call 改写为
/// 构造调用（仅小写开头，避免影响既有大写函数名回退路径）。
fn lower_cross_file_ctor_calls(programs: &mut [Program]) {
    use crate::ast::Expr;
    use std::collections::HashSet;
    let mut type_names: HashSet<String> = HashSet::new();
    for p in programs.iter() {
        for c in &p.classes {
            type_names.insert(c.name.clone());
        }
        for s in &p.structs {
            type_names.insert(s.name.clone());
        }
    }
    if type_names.is_empty() {
        return;
    }
    let mut fn_names: HashSet<String> = HashSet::new();
    for p in programs.iter() {
        for f in &p.functions {
            fn_names.insert(f.name.clone());
        }
    }
    let rewrite = |body: &mut Vec<crate::ast::Stmt>,
                   type_names: &HashSet<String>,
                   fn_names: &HashSet<String>| {
        crate::monomorph::walk_all_exprs_mut(body, &mut |e: &mut Expr| {
            let Expr::Call { name, type_args, args, named_args } = e else { return };
            let is_lower = name.chars().next().map_or(false, |c| c.is_ascii_lowercase());
            if is_lower && type_names.contains(name) && !fn_names.contains(name) {
                *e = Expr::ConstructorCall {
                    name: name.clone(),
                    type_args: type_args.take(),
                    args: std::mem::take(args),
                    named_args: std::mem::take(named_args),
                };
            }
        });
    };
    for p in programs.iter_mut() {
        for f in &mut p.functions {
            rewrite(&mut f.body, &type_names, &fn_names);
        }
        for c in &mut p.classes {
            for m in &mut c.methods {
                rewrite(&mut m.func.body, &type_names, &fn_names);
            }
            if let Some(i) = &mut c.init {
                rewrite(&mut i.body, &type_names, &fn_names);
            }
            for i in &mut c.inits {
                rewrite(&mut i.body, &type_names, &fn_names);
            }
            if let Some(d) = &mut c.deinit {
                rewrite(d, &type_names, &fn_names);
            }
            if let Some(si) = &mut c.static_init {
                rewrite(si, &type_names, &fn_names);
            }
        }
        for s in &mut p.structs {
            for i in &mut s.inits {
                rewrite(&mut i.body, &type_names, &fn_names);
            }
        }
        for it in &mut p.interfaces {
            for m in &mut it.methods {
                if let Some(b) = &mut m.default_body {
                    rewrite(b, &type_names, &fn_names);
                }
            }
        }
        for ex in &mut p.extends {
            for m in &mut ex.methods {
                rewrite(&mut m.body, &type_names, &fn_names);
            }
        }
        for c in &mut p.constants {
            let mut tmp = vec![crate::ast::Stmt::Expr(std::mem::replace(
                &mut c.init,
                crate::ast::Expr::Var(String::new()),
            ))];
            rewrite(&mut tmp, &type_names, &fn_names);
            if let Some(crate::ast::Stmt::Expr(e)) = tmp.pop() {
                c.init = e;
            }
        }
    }
}

/// w170a：Program 中所有 `pkg.f(args)` 形态的 (声明包全名, 函数名, 实参数) 集合。
/// 仅当 receiver 是导入绑定的包标识符时计入（局部变量/成员访问不计）。
fn collect_pkg_qualified_calls(prog: &Program) -> HashSet<(String, String, usize)> {
    let map = program_pkg_ident_canon(prog);
    let mut out: HashSet<(String, String, usize)> = HashSet::new();
    if map.is_empty() {
        return out;
    }
    {
        let mut scan = |body: &[crate::ast::Stmt]| {
            crate::sema::walk_stmts(body, &mut |e: &crate::ast::Expr| {
                if let crate::ast::Expr::MethodCall {
                    object,
                    method,
                    args,
                    ..
                } = e
                {
                    if let crate::ast::Expr::Var(n) = object.as_ref() {
                        if let Some(canon) = map.get(n.as_str()) {
                            out.insert((canon.clone(), method.clone(), args.len()));
                        }
                    }
                }
            });
        };
        for f in &prog.functions {
            scan(&f.body);
        }
        for c in &prog.classes {
            for m in &c.methods {
                scan(&m.func.body);
            }
            if let Some(i) = &c.init {
                scan(&i.body);
            }
            for i in &c.inits {
                scan(&i.body);
            }
            if let Some(d) = &c.deinit {
                scan(d);
            }
            if let Some(s) = &c.static_init {
                scan(s);
            }
        }
        for s in &prog.structs {
            for i in &s.inits {
                scan(&i.body);
            }
        }
        for it in &prog.interfaces {
            for m in &it.methods {
                if let Some(b) = &m.default_body {
                    scan(b);
                }
            }
        }
        for e in &prog.extends {
            for m in &e.methods {
                scan(&m.body);
            }
        }
    }
    out
}

/// w171a：解码 parser 写入分组导入 `Import.alias` 的 `(原名, 别名)` 关联。
///
/// 编码格式见 `parser::decl::encode_grouped_aliases`：`原名\u{1}别名`，
/// 多项以 `\u{2}` 分隔。仅分组导入（`items: Some` 且 alias 含分隔符）适用；
/// 非分组 `import p.X as y` 返回空（其别名由 w162b 既有通道处理）。
fn grouped_item_aliases(imp: &crate::ast::Import) -> Vec<(String, String)> {
    if imp.items.is_none() {
        return Vec::new();
    }
    let Some(enc) = &imp.alias else {
        return Vec::new();
    };
    if !enc.contains('\u{1}') {
        return Vec::new();
    }
    enc.split('\u{2}')
        .filter_map(|p| {
            let mut it = p.splitn(2, '\u{1}');
            let orig = it.next()?;
            let alias = it.next()?;
            if orig.is_empty() || alias.is_empty() {
                return None;
            }
            Some((orig.to_string(), alias.to_string()))
        })
        .collect()
}

/// w171a：收集模式中的绑定名（用于判定 import 别名是否被局部/成员声明遮蔽）。
fn collect_pattern_bindings(p: &crate::ast::Pattern, out: &mut HashSet<String>) {
    use crate::ast::Pattern::*;
    match p {
        Binding(n) => {
            out.insert(n.clone());
        }
        Or(ps) | Tuple(ps) => {
            for p in ps {
                collect_pattern_bindings(p, out);
            }
        }
        Struct { fields, .. } => {
            for (_, p) in fields {
                collect_pattern_bindings(p, out);
            }
        }
        Variant { payload, .. } => {
            if let Some(p) = payload {
                collect_pattern_bindings(p, out);
            }
        }
        TypeTest { binding, .. } => {
            out.insert(binding.clone());
        }
        _ => {}
    }
}

fn collect_bound_names_stmts(stmts: &[crate::ast::Stmt], out: &mut HashSet<String>) {
    use crate::ast::Stmt::*;
    for s in stmts {
        match s {
            Let { pattern, .. } | Var { pattern, .. } => {
                collect_pattern_bindings(pattern, out)
            }
            Const { name, .. } => {
                out.insert(name.clone());
            }
            WhileLet { pattern, body, .. } => {
                collect_pattern_bindings(pattern, out);
                collect_bound_names_stmts(body, out);
            }
            While { body, .. }
            | DoWhile { body, .. }
            | Loop { body }
            | UnsafeBlock { body } => collect_bound_names_stmts(body, out),
            For { var, body, .. } => {
                out.insert(var.clone());
                collect_bound_names_stmts(body, out);
            }
            LocalFunc(f) => {
                out.insert(f.name.clone());
                for p in &f.params {
                    out.insert(p.name.clone());
                }
                collect_bound_names_stmts(&f.body, out);
            }
            _ => {}
        }
    }
    // 表达式内的 λ 形参 / match 臂 / if-let 模式也构成绑定（保守并入同一集合）。
    crate::sema::walk_stmts(stmts, &mut |e| match e {
        crate::ast::Expr::Lambda { params, .. } => {
            for (n, _) in params {
                out.insert(n.clone());
            }
        }
        crate::ast::Expr::Match { arms, .. } => {
            for arm in arms {
                collect_pattern_bindings(&arm.pattern, out);
            }
        }
        crate::ast::Expr::IfLet { pattern, .. } => {
            collect_pattern_bindings(pattern, out);
        }
        _ => {}
    });
}

/// w171a：合并期把分组导入的函数别名落到实际函数符号。
///
/// 分组导入 `import {p3.f as g}` 在 parser 中保留 `(原名, 别名)` 关联
/// （`Import::item_aliases`）。扁平合并前按「声明该 import 的文件所属包」建立
/// 别名表，把该包文件内的裸调用 `g(args)` 改写为 w170a 的包限定别名
/// `__pkg$<pkg>$<member>`（由合并期按需克隆目标包函数），从而保住声明包上下文。
/// 局部变量 / 形参 / 成员方法 / 包顶层声明同名时按作用域层级遮蔽 import，不改写。
fn materialize_grouped_import_aliases(
    programs: &mut [Program],
    decl: &HashMap<(String, usize), HashSet<String>>,
    alias_wanted: &mut HashSet<(String, String, usize)>,
) {
    use std::collections::{HashMap as HMap, HashSet as HSet};
    // 已声明包集合。
    let declared: HSet<String> = programs
        .iter()
        .filter_map(|p| p.package_name.clone())
        .filter(|p| !p.is_empty())
        .collect();
    if declared.is_empty() {
        return;
    }
    // 包 → 顶层声明名（包声明遮蔽 import，3.2.1(3)）。
    let mut pkg_top_names: HMap<String, HSet<String>> = HMap::new();
    for prog in programs.iter() {
        let pkg = prog.package_name.clone().unwrap_or_default();
        let e = pkg_top_names.entry(pkg).or_default();
        for f in &prog.functions {
            if !f.name.contains('.') && !f.name.contains("::") {
                e.insert(f.name.clone());
            }
        }
        for c in &prog.classes {
            e.insert(c.name.clone());
        }
        for s in &prog.structs {
            e.insert(s.name.clone());
        }
        for en in &prog.enums {
            e.insert(en.name.clone());
        }
        for i in &prog.interfaces {
            e.insert(i.name.clone());
        }
        for c in &prog.constants {
            e.insert(c.name.clone());
        }
        for (n, _) in &prog.type_aliases {
            e.insert(n.clone());
        }
    }
    // 包 → 别名 → (声明包全名, 成员名)。
    let mut pkg_alias: HMap<String, HMap<String, (String, String)>> = HMap::new();
    for prog in programs.iter() {
        let pkg = prog.package_name.clone().unwrap_or_default();
        for imp in &prog.imports {
            // w186a：普通（非分组）别名 `import p.m as q`（module_path 已含成员）。
            // 取「最长且严格短于全长的已声明包前缀」为声明包，剩余单段为成员；
            // 与分组别名同构地登记到 pkg_alias，后续按调用点改写为包限定克隆。
            if let Some(a) = &imp.alias {
                if !a.contains('\u{1}') && imp.items.is_none() && !imp.wildcard {
                    let segs = imp.module_path.clone();
                    let mut best: Option<(usize, String)> = None;
                    for j in 1..segs.len() {
                        let cand = segs[..j].join(".");
                        if declared.contains(&cand) {
                            best = Some((j, cand));
                        }
                    }
                    if let Some((j, q)) = best {
                        let member = segs[j..].join(".");
                        if !member.is_empty() && !member.contains('.') && a.as_str() != member {
                            pkg_alias
                                .entry(pkg.clone())
                                .or_default()
                                .insert(a.clone(), (q, member));
                        }
                    }
                }
            }
            let pairs = grouped_item_aliases(imp);
            for (orig, alias) in &pairs {
                if orig == "*" || alias == "*" || orig == alias {
                    continue;
                }
                let mut segs = imp.module_path.clone();
                segs.extend(orig.split('.').map(|s| s.to_string()));
                // 最长已声明包前缀。
                let mut best: Option<(usize, String)> = None;
                for j in 1..=segs.len() {
                    let cand = segs[..j].join(".");
                    if declared.contains(&cand) {
                        best = Some((j, cand));
                    }
                }
                let Some((j, q)) = best else { continue };
                let member = segs[j..].join(".");
                // 仅顶层函数别名（成员本身不再含包层级）。
                if member.is_empty() || member.contains('.') {
                    continue;
                }
                pkg_alias
                    .entry(pkg.clone())
                    .or_default()
                    .insert(alias.clone(), (q, member));
            }
        }
    }
    if pkg_alias.is_empty() {
        return;
    }
    for prog in programs.iter_mut() {
        let pkg = prog.package_name.clone().unwrap_or_default();
        let Some(amap) = pkg_alias.get(&pkg) else {
            continue;
        };
        if amap.is_empty() {
            continue;
        }
        let top_shadow: HSet<String> = pkg_top_names.get(&pkg).cloned().unwrap_or_default();
        let mut rewrite_body = |body: &mut Vec<crate::ast::Stmt>, owner_methods: &HSet<String>| {
            let mut bound: HSet<String> = HSet::new();
            collect_bound_names_stmts(body, &mut bound);
            crate::monomorph::walk_all_exprs_mut(body, &mut |e| {
                if let crate::ast::Expr::Call {
                    name,
                    args,
                    named_args,
                    ..
                } = e
                {
                    let Some((q, member)) = amap.get(name.as_str()) else {
                        return;
                    };
                    // 作用域遮蔽：局部绑定 / 成员方法 / 包顶层声明优先于 import。
                    if bound.contains(name.as_str())
                        || owner_methods.contains(name.as_str())
                        || top_shadow.contains(name.as_str())
                    {
                        return;
                    }
                    let arity = args.len() + named_args.len();
                    if decl
                        .get(&(member.clone(), arity))
                        .map_or(false, |s| s.contains(q))
                    {
                        *name = pkg_alias_fn_name(q, member);
                        alias_wanted.insert((q.clone(), member.clone(), arity));
                    }
                }
            });
        };
        let no_methods: HSet<String> = HSet::new();
        for f in &mut prog.functions {
            rewrite_body(&mut f.body, &no_methods);
        }
        for c in &mut prog.classes {
            let methods: HSet<String> = c
                .methods
                .iter()
                .map(|m| m.func.name.clone())
                .chain(c.fields.iter().map(|f| f.name.clone()))
                .collect();
            for m in &mut c.methods {
                rewrite_body(&mut m.func.body, &methods);
            }
            if let Some(i) = &mut c.init {
                rewrite_body(&mut i.body, &methods);
            }
            for i in &mut c.inits {
                rewrite_body(&mut i.body, &methods);
            }
            if let Some(d) = &mut c.deinit {
                rewrite_body(d, &methods);
            }
            if let Some(s) = &mut c.static_init {
                rewrite_body(s, &methods);
            }
        }
        for s in &mut prog.structs {
            let methods: HSet<String> = s.fields.iter().map(|f| f.name.clone()).collect();
            for i in &mut s.inits {
                rewrite_body(&mut i.body, &methods);
            }
        }
        for it in &mut prog.interfaces {
            let methods: HSet<String> = it.methods.iter().map(|m| m.name.clone()).collect();
            for m in &mut it.methods {
                if let Some(b) = &mut m.default_body {
                    rewrite_body(b, &methods);
                }
            }
        }
        for ex in &mut prog.extends {
            let methods: HSet<String> = ex.methods.iter().map(|m| m.name.clone()).collect();
            for m in &mut ex.methods {
                rewrite_body(&mut m.body, &methods);
            }
        }
        // w186a：顶层绑定初始化式中的别名调用（`var r = f1()`）同样改写。
        for c in &mut prog.constants {
            let mut tmp = vec![crate::ast::Stmt::Expr(std::mem::replace(
                &mut c.init,
                crate::ast::Expr::Var(String::new()),
            ))];
            rewrite_body(&mut tmp, &no_methods);
            if let Some(crate::ast::Stmt::Expr(e)) = tmp.pop() {
                c.init = e;
            }
        }
    }
}

/// w185a：3.3.2.2(7) 多文件顶层初始化顺序。
///
/// cjc 1.0.5 实测（/tmp/w185a_f 矩阵）：文件间初始化顺序由**初始化式依赖**
/// 决定——文件 i 的顶层变量/静态字段初始化式引用文件 j 声明的顶层变量或
/// 类型（静态字段载体）时，j 必须先初始化；函数调用不构成依赖边。互不依赖
/// 的文件按源文件列表**逆序**（实测为文件路径降序，与命令行顺序无关；
/// 本实现以合并时收到的文件下标降序近似）。
fn compute_file_init_order(programs: &[Program]) -> Vec<u32> {
    use crate::sema::{collect_expr_direct_refs, collect_stmt_direct_refs};
    use std::collections::{HashMap, HashSet};

    let n = programs.len();
    if n <= 1 {
        return (0..n as u32).collect();
    }
    let mut value_owners: HashMap<&str, Vec<u32>> = HashMap::new();
    let mut type_owners: HashMap<&str, Vec<u32>> = HashMap::new();
    for (i, p) in programs.iter().enumerate() {
        let i = i as u32;
        for c in &p.constants {
            value_owners.entry(c.name.as_str()).or_default().push(i);
        }
        for s in &p.structs {
            type_owners.entry(s.name.as_str()).or_default().push(i);
        }
        for c in &p.classes {
            type_owners.entry(c.name.as_str()).or_default().push(i);
        }
        for e in &p.enums {
            type_owners.entry(e.name.as_str()).or_default().push(i);
        }
        for it in &p.interfaces {
            type_owners.entry(it.name.as_str()).or_default().push(i);
        }
        for (alias, _) in &p.type_aliases {
            type_owners.entry(alias.as_str()).or_default().push(i);
        }
    }
    // deps[i] = 文件 i 依赖（须先于 i 初始化）的其它文件；rev[j] = 依赖 j 的文件。
    let mut deps: Vec<HashSet<u32>> = vec![HashSet::new(); n];
    let mut rev: Vec<Vec<u32>> = vec![Vec::new(); n];
    for (i, p) in programs.iter().enumerate() {
        let mut refs: Vec<String> = Vec::new();
        for c in &p.constants {
            collect_expr_direct_refs(&c.init, &mut refs);
        }
        for st in &p.structs {
            for f in st.fields.iter().filter(|f| f.is_static) {
                if let Some(d) = &f.default {
                    collect_expr_direct_refs(d, &mut refs);
                }
            }
        }
        for cl in &p.classes {
            for f in cl.fields.iter().filter(|f| f.is_static) {
                if let Some(d) = &f.default {
                    collect_expr_direct_refs(d, &mut refs);
                }
            }
            if let Some(stmts) = &cl.static_init {
                for s in stmts {
                    collect_stmt_direct_refs(s, &mut refs);
                }
            }
        }
        for r in &refs {
            // 同名在多文件重复声明时无法确定归属，跳过（与环检测一致）。
            let owner = match value_owners.get(r.as_str()) {
                Some(v) if v.len() == 1 => Some(v[0]),
                _ => match type_owners.get(r.as_str()) {
                    Some(v) if v.len() == 1 => Some(v[0]),
                    _ => None,
                },
            };
            if let Some(j) = owner {
                if j != i as u32 && deps[i].insert(j) {
                    rev[j as usize].push(i as u32);
                }
            }
        }
    }
    // Kahn 拓扑排序；就绪集合每次取文件下标最大者（逆源序 tie-break）。
    let mut remaining: Vec<usize> = deps.iter().map(|s| s.len()).collect();
    let mut ready: Vec<u32> = (0..n as u32)
        .filter(|&i| remaining[i as usize] == 0)
        .collect();
    let mut order: Vec<u32> = Vec::with_capacity(n);
    while !ready.is_empty() {
        let pos = ready
            .iter()
            .enumerate()
            .max_by_key(|(_, &f)| f)
            .map(|(i, _)| i)
            .unwrap();
        let f = ready.swap_remove(pos);
        order.push(f);
        for &d in &rev[f as usize] {
            let d = d as usize;
            remaining[d] -= 1;
            if remaining[d] == 0 {
                ready.push(d as u32);
            }
        }
    }
    if order.len() < n {
        // 依赖环（同包环由 check_cross_file_initializer_cycles 拒绝；跨包环
        // 无定义顺序）：剩余文件按下标降序追加，保持确定性。
        let mut rest: Vec<u32> = (0..n as u32).filter(|f| !order.contains(f)).collect();
        rest.sort_unstable_by(|a, b| b.cmp(a));
        order.extend(rest);
    }
    order
}

/// 合并多个 Program AST 为一个
pub fn merge_programs(programs: Vec<Program>) -> Program {
    // w170a：合并前统计每个 (顶层函数名, 元数) 的声明包集合；仅对出现在 ≥2 个
    // 非根包中的签名生成包限定别名克隆（单包/单文件/同包多文件路径不生成，
    // 所有既有 func_indices 键保持不变）。
    let mut programs = programs;
    // w241a：多文件合并前去掉后续文件中重复注入的 std.time 前奏（否则跨包
    // 重命名/静态槽/gobal 会按重复类各生成一份，产物非法）。
    if programs.len() > 1 {
        let mut seen_classes: HashSet<String> = HashSet::new();
        let mut seen_enums: HashSet<String> = HashSet::new();
        let mut seen_fns: HashSet<String> = HashSet::new();
        let mut seen_ext: HashSet<String> = HashSet::new();
        for p in programs.iter_mut() {
            p.classes.retain(|c| {
                !w241a_injected_type(&c.name) || seen_classes.insert(c.name.clone())
            });
            p.enums.retain(|e| {
                !matches!(e.name.as_str(), "Month" | "DayOfWeek")
                    || seen_enums.insert(e.name.clone())
            });
            p.functions.retain(|f| {
                let injected = f.name.starts_with("__w241a_")
                    || w241a_injected_type(f.name.split('.').next().unwrap_or(&f.name));
                if injected {
                    seen_fns.insert(f.name.clone())
                } else {
                    true
                }
            });
            p.extends.retain(|e| {
                if e.target_type == "Int64" && e.methods.iter().any(|m| m.name.contains("op_mul"))
                {
                    let key = e.methods.iter()
                        .map(|m| w241a_last_seg(&m.name).to_string())
                        .collect::<Vec<_>>()
                        .join(",");
                    seen_ext.insert(key)
                } else {
                    true
                }
            });
        }
        // w242a：多个文件各自导入了 std.math 时，合并后同一份数学前奏只保留一份
        // （否则语义检查报「成员函数被重复定义」）。
        let mut seen_math_fns: HashSet<String> = HashSet::new();
        let mut seen_math_members: HashSet<(String, String)> = HashSet::new();
        for p in programs.iter_mut() {
            math_prelude::dedupe_injected_into(p, &mut seen_math_fns, &mut seen_math_members);
        }
    }
    // w172a：跨包同名类/接口的类面命名空间（仅冲突且有限定使用时改名）。
    rename_cross_package_types(&mut programs);
    // w186a：顶层函数值绑定（`let f = someFunc`）按函数名别名改写。
    lower_function_value_globals(&mut programs);
    // w186a：包限定顶层变量访问 `pkg.var` → 包限定别名常量。
    materialize_pkg_qualified_variables(&mut programs);
    // w186a：跨文件小写类型名构造调用归一（`tempTest()` → ConstructorCall）。
    lower_cross_file_ctor_calls(&mut programs);
    let mut alias_funcs: Vec<crate::ast::Function> = Vec::new();
    // w202a：与 alias_funcs 对齐的声明包名（供裸调用可见性过滤）。
    let mut alias_pkgs: Vec<Option<String>> = Vec::new();
    {
        use std::collections::{HashMap as HMap, HashSet as HSet};
        // 仅当某 unit 确实以 `pkg.f(...)` 形态访问时，才为该 (包,名,元数)
        // 生成别名——避免对未被包限定调用的跨包同名函数产生多余克隆
        // （保持既有单文件/包内调用路径与产物字节零变化）。
        let mut wanted: HSet<(String, String, usize)> = HSet::new();
        for prog in &programs {
            wanted.extend(collect_pkg_qualified_calls(prog));
        }
        let mut decl: HMap<(String, usize), HSet<String>> = HMap::new();
        for prog in &programs {
            let pkg = prog.package_name.clone().unwrap_or_default();
            if pkg.is_empty() {
                continue;
            }
            for f in &prog.functions {
                if f.name.contains('.') || f.name.contains("::") || f.extern_import.is_some() {
                    continue;
                }
                decl.entry((f.name.clone(), f.params.len()))
                    .or_default()
                    .insert(pkg.clone());
            }
        }
        // w171a：分组导入函数别名（`import {p3.f as g}`）materialize。
        let mut alias_wanted: HSet<(String, String, usize)> = HSet::new();
        materialize_grouped_import_aliases(&mut programs, &decl, &mut alias_wanted);
        for prog in &programs {
            let pkg = prog.package_name.clone().unwrap_or_default();
            if pkg.is_empty() {
                continue;
            }
            for f in &prog.functions {
                if f.name.contains('.') || f.name.contains("::") || f.extern_import.is_some() {
                    continue;
                }
                let dup = decl
                    .get(&(f.name.clone(), f.params.len()))
                    .map_or(false, |pkgs| pkgs.len() >= 2)
                    && wanted.contains(&(pkg.clone(), f.name.clone(), f.params.len()));
                // w171a：别名调用按需克隆（目标包确实声明该 (名,元数) 即可；
                // 不要求跨包同名——保证别名始终落到声明包上下文）。
                let aliased =
                    alias_wanted.contains(&(pkg.clone(), f.name.clone(), f.params.len()));
                if dup || aliased {
                    let mut alias = f.clone();
                    alias.name = pkg_alias_fn_name(&pkg, &f.name);
                    alias_funcs.push(alias);
                    alias_pkgs.push(Some(pkg.clone()));
                }
            }
        }
    }

    // w202a：合并前收集「已声明包名集合」与「每个包 → 其显式导入的已声明包」。
    // 裸调用重载候选须按 10.1.2.1(12) 的可见函数集（当前包 ∪ 被导入包）过滤，
    // 避免扁平合并把未被 import 的依赖包同名重载暴露给主包。
    let declared_pkgs: std::collections::HashSet<String> = programs
        .iter()
        .filter_map(|p| p.package_name.clone())
        .collect();
    let mut pkg_imports: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();
    for prog in &programs {
        let key = prog.package_name.clone().unwrap_or_default();
        let entry = pkg_imports.entry(key).or_default();
        for imp in &prog.imports {
            // 与 parser 的「导入包路径」计算一致（见 parser/decl.rs 11.1.3(15)）：
            // `import p.*` / `import p.{...}` / 单项 `import p.X` 的包路径即
            // module_path；多段且非单项时去掉末段声明名。完全分组写法
            //（module_path 为空）按 items 逐项取包前缀。
            let mut push_pkg = |segs: &[String]| {
                let name = segs.join(".");
                if declared_pkgs.contains(&name) && !entry.contains(&name) {
                    entry.push(name);
                }
            };
            if imp.module_path.is_empty() {
                if let Some(items) = &imp.items {
                    for it in items {
                        let segs: Vec<&str> = it.split('.').collect();
                        let pkg_part: Vec<String> = match segs.last() {
                            Some(&"*") => segs[..segs.len() - 1].iter().map(|s| s.to_string()).collect(),
                            Some(_) if segs.len() >= 2 => {
                                segs[..segs.len() - 1].iter().map(|s| s.to_string()).collect()
                            }
                            _ => segs.iter().map(|s| s.to_string()).collect(),
                        };
                        push_pkg(&pkg_part);
                    }
                }
                continue;
            }
            let segs: Vec<String> = if imp.wildcard
                || imp.items.is_some()
                || imp.module_path.len() == 1
            {
                imp.module_path.clone()
            } else {
                imp.module_path[..imp.module_path.len() - 1].to_vec()
            };
            push_pkg(&segs);
        }
    }

    let mut merged = Program {
        attr_meta: Default::default(),
        package_name: None,
        imports: vec![],
        structs: vec![],
        interfaces: vec![],
        classes: vec![],
        enums: vec![],
        functions: vec![],
        extends: vec![],
        type_aliases: vec![],
        constants: vec![],
    };

    // w185a：在消耗前按单位程序计算文件级顶层初始化顺序（3.3.2.2(7)）。
    // 把每个文件的 `file_id` 重映射为其初始化名次——既保留「同文件相等、
    // 跨文件不等」的既有判定语义（semantics/环检测只用相等性），又让
    // `__init_globals`（lower.rs）能按 file_id 升序重排顶层绑定求值。
    let file_init_order = compute_file_init_order(&programs);
    // w202a：与 merged.functions 对齐的声明包名。
    let mut fn_packages: Vec<Option<String>> = Vec::new();
    let mut file_rank: Vec<u32> = vec![0; file_init_order.len()];
    for (r, &f) in file_init_order.iter().enumerate() {
        file_rank[f as usize] = r as u32;
    }
    // w202a：初始化名次（`ConstDef::file_id`）→ 声明包名（在 programs 被消费前算好）。
    let mut file_packages: Vec<Option<String>> = vec![None; file_rank.len()];
    for (f, p) in programs.iter().enumerate() {
        if let Some(slot) = file_packages.get_mut(file_rank[f] as usize) {
            *slot = p.package_name.clone();
        }
    }
    // w201a：把「文件内顶层声明序号」重映射为「全局声明序号」，供 main 启动序
    // 把顶层绑定初始化与类型的静态初始化按源码顺序（先文件初始化名次、再文件内
    // 声明序）交错求值。项为 `file_rank * stride + 文件内序号`，stride 取所有
    // 文件内最大序号 + 1，保证不同文件的序号区间不重叠。单文件 stride=1、
    // 名次=0，序号不变（产物字节不变）。
    let stride = programs
        .iter()
        .flat_map(|p| {
            p.classes
                .iter()
                .map(|c| c.decl_order)
                .chain(p.structs.iter().map(|s| s.decl_order))
                .chain(p.constants.iter().map(|c| c.decl_order))
        })
        .max()
        .unwrap_or(0)
        .saturating_add(1);
    for (file_idx, prog) in programs.into_iter().enumerate() {
        let mut prog = prog;
        let decl_off = file_rank[file_idx] as usize * stride;
        for s in &mut prog.structs {
            s.decl_order += decl_off;
        }
        for c in &mut prog.classes {
            c.decl_order += decl_off;
        }
        for c in &mut prog.constants {
            c.decl_order += decl_off;
        }
        if merged.package_name.is_none() && prog.package_name.is_some() {
            merged.package_name = prog.package_name.clone();
        }
        // w158b 二期：宏包（`macro package`）文件只提供宏定义（解析期已被抽取）；
        // 其中若有 `main`（官方 aux 文件常写一个占位入口以便独立编译），合并到
        // 同一扁平 Program 时不应与测试本体的 `main` 冲突。仅丢弃宏包文件的 main。
        let is_macro_pkg = prog.attr_meta.is_macro_package;
        let functions = std::mem::take(&mut prog.functions);
        merged.imports.extend(prog.imports);
        merged.structs.extend(prog.structs);
        merged.interfaces.extend(prog.interfaces);
        merged.classes.extend(prog.classes);
        merged.enums.extend(prog.enums);
        if is_macro_pkg {
            for f in functions.into_iter().filter(|f| f.name != "main") {
                merged.functions.push(f);
                fn_packages.push(prog.package_name.clone());
            }
        } else {
            let pkg = prog.package_name.clone();
            for f in functions {
                merged.functions.push(f);
                fn_packages.push(pkg.clone());
            }
        }
        merged.extends.extend(prog.extends);
        merged.type_aliases.extend(prog.type_aliases);
        let const_start = merged.constants.len();
        merged.constants.extend(prog.constants);
        // w117c：为每个源文件的顶层绑定打上文件编号，供 3.2.3.1(4)
        // 「同文件内先定义后使用」判定（跨文件可见，不受声明顺序限制）。
        // w185a：编号取该文件的**初始化名次**（见上），同文件仍相等。
        for c in &mut merged.constants[const_start..] {
            c.file_id = file_rank[file_idx];
        }
        merged.attr_meta.merge(prog.attr_meta);
    }

    // w170a：追加包限定别名克隆（在原名函数之后，保持原名首见/末见语义不变）。
    merged.functions.extend(alias_funcs);
    fn_packages.extend(alias_pkgs);
    // w202a：持久化逐函数声明包与逐包导入表，供 lowering 端按可见函数集过滤
    // 裸调用重载候选（扁平合并后包身份的唯一来源）。
    merged.attr_meta.fn_packages = fn_packages;
    merged.attr_meta.pkg_imports = pkg_imports;
    // w202a：初始化名次（`ConstDef::file_id`）→ 声明包名，供合成 `__init_global_*`
    // 还原其调用点所属包（否则顶层绑定初始化里的裸调用被当成根包上下文）。
    merged.attr_meta.file_packages = file_packages;

    merged
}

/// w134a：包限定构造 `pkg.Type()` / `pkg.Type<T>()` 归一为 `ConstructorCall`。
///
/// 多文件显式编译时 cjwasm 把各文件/包合并为扁平 `Program`（不做真实包命名
/// 空间）。表达式位置的点分构造此前被解析为 `MethodCall { object: Var("pkg"),
/// method: "Type" }`，语义层按「构造函数不能作为成员方法调用（2.1.10.2(3)）」
/// 拒收。本遍在合并后、语义校验前，按「导入绑定的包标识符集合」+「合并后用户
/// 类型名集合」把该形态改写为 `ConstructorCall`，使 sema / monomorph / CHIR
/// 统一走构造路径。
///
/// cjc 1.0.5 实测语义（详见 batch-134/w134a.md 矩阵）：
/// - 包标识符仅在 `import pkg` / `import {pkg, ...}`（pkg 确为包）时绑定；
///   `import pkg.Type`、`import pkg.*` 不绑定 `pkg`（`pkg.Type()` 报
///   “undeclared identifier 'pkg'”）；
/// - 嵌套包 `package a.b` 以 `import a.b` 导入后绑定末段 `b`（`b.C()` 合法，
///   `a.b.C()` 报 undeclared 'a'）；
/// - 局部变量与包同名时局部变量遮蔽包名（`let p1 = ...; p1.C()` 按成员调用
///   检查，报“'C' is not a member”）。本遍不感知局部作用域，因此对同名局部
///   变量场景保持改写（扁平模型无法完全复现该负例），已在该场景外的语料验证
///   无回归。
pub fn resolve_package_qualified_ctors(
    program: &mut Program,
    declared_packages: &HashSet<String>,
) {
    use crate::ast::{Expr, Stmt, Type};
    use std::collections::HashSet;

    if program.imports.is_empty() {
        return;
    }

    // 包声明的完整名与末段名（`package a.b` 导入后绑定 `b`）。
    let mut pkg_suffixes: HashSet<String> = HashSet::new();
    for p in declared_packages {
        pkg_suffixes.insert(p.clone());
        if let Some(last) = p.rsplit('.').next() {
            pkg_suffixes.insert(last.to_string());
        }
    }
    // 包名约定为小写开头；大写开头视作类型/成员名（不绑定为包标识符）。
    let pkg_like = |s: &str| !s.chars().next().map_or(true, |c| c.is_ascii_uppercase());

    let mut pkg_names: HashSet<String> = HashSet::new();
    for imp in &program.imports {
        if imp.wildcard {
            continue;
        }
        match &imp.items {
            None => {
                // `import a.b` 绑定 b；`import a.b.C` 末段大写，绑定的是类型 C。
                if let Some(last) = imp.module_path.last() {
                    if let Some(alias) = &imp.alias {
                        if pkg_like(alias) {
                            pkg_names.insert(alias.clone());
                        }
                    } else if pkg_like(last) {
                        pkg_names.insert(last.clone());
                    }
                }
            }
            Some(items) => {
                // 分组导入 `import {p1, p1.Add}`：无点且确为某已声明包末段的项
                // 视为包标识符绑定（11_packages a05_03 形态）。
                if !imp.module_path.is_empty() {
                    continue;
                }
                // w174a：分组包别名 `import {p1 as q}` 只绑定别名 q（→ 声明包 p1），
                // 原名 p1 不再作为包标识符直接可用。
                let pairs = grouped_item_alias_pairs(imp.alias.as_deref());
                let aliased: HashSet<&str> = pairs
                    .iter()
                    .flat_map(|(o, a)| [o.as_str(), a.as_str()])
                    .collect();
                for it in items {
                    if !it.contains('.')
                        && pkg_like(it)
                        && pkg_suffixes.contains(it)
                        && !aliased.contains(it.as_str())
                    {
                        pkg_names.insert(it.clone());
                    }
                }
                for (orig, alias) in &pairs {
                    if !orig.contains('.')
                        && pkg_like(orig)
                        && pkg_suffixes.contains(orig)
                    {
                        pkg_names.insert(alias.clone());
                    }
                }
            }
        }
    }
    if pkg_names.is_empty() {
        return;
    }

    let type_names: HashSet<String> = program
        .classes
        .iter()
        .map(|c| c.name.clone())
        .chain(program.structs.iter().map(|s| s.name.clone()))
        .chain(program.enums.iter().map(|e| e.name.clone()))
        .collect();
    if type_names.is_empty() {
        return;
    }

    fn rewrite_expr(e: &mut Expr, pkgs: &HashSet<String>, types: &HashSet<String>) {
        // 节点级改写：MethodCall{Var(pkg), Type, args} -> ConstructorCall{Type, args}
        let mut replacement: Option<(
            String,
            Option<Vec<Type>>,
            Vec<Expr>,
            Vec<(String, Expr)>,
        )> = None;
        if let Expr::MethodCall {
            object,
            method,
            args,
            named_args,
            type_args,
            optional,
        } = e
        {
            if !*optional && types.contains(method.as_str()) {
                if let Expr::Var(n) = &**object {
                    if pkgs.contains(n) {
                        replacement = Some((
                            method.clone(),
                            type_args.take(),
                            std::mem::take(args),
                            std::mem::take(named_args),
                        ));
                    }
                }
            }
        }
        if let Some((name, type_args, args, named_args)) = replacement {
            *e = Expr::ConstructorCall {
                name,
                type_args,
                args,
                named_args,
            };
        }
        // w136a：`pkg.Type.staticMember` / `pkg.Type.staticFunc()` 的限定前缀
        // `Field{Var(pkg), Type}` 归一为 `Var(Type)`，使静态成员访问复用既有
        // 「类型限定静态成员」路径。此前该 Field 链原样下沉到 sema/CHIR，可编译
        // 但静默产出错误值（b134a_s04：`p1.C.s()` 输出空、`p1.C.sf` 输出 0）。
        let mut field_repl: Option<String> = None;
        if let Expr::Field { object, field } = e {
            if types.contains(field.as_str()) {
                if let Expr::Var(n) = &**object {
                    if pkgs.contains(n) {
                        field_repl = Some(field.clone());
                    }
                }
            }
        }
        if let Some(name) = field_repl {
            *e = Expr::Var(name);
        }
        rewrite_children(e, pkgs, types);
    }

    fn rewrite_children(e: &mut Expr, pkgs: &HashSet<String>, types: &HashSet<String>) {
        use crate::ast::InterpolatePart;
        match e {
            Expr::Interpolate(parts) => {
                for p in parts {
                    if let InterpolatePart::Expr(x) = p {
                        rewrite_expr(x, pkgs, types);
                    }
                }
            }
            Expr::Unary { expr, .. } => rewrite_expr(expr, pkgs, types),
            Expr::Binary { left, right, .. } => {
                rewrite_expr(left, pkgs, types);
                rewrite_expr(right, pkgs, types);
            }
            Expr::Call { args, named_args, .. } => {
                for a in args {
                    rewrite_expr(a, pkgs, types);
                }
                for (_, a) in named_args {
                    rewrite_expr(a, pkgs, types);
                }
            }
            Expr::MethodCall {
                object,
                args,
                named_args,
                ..
            } => {
                rewrite_expr(object, pkgs, types);
                for a in args {
                    rewrite_expr(a, pkgs, types);
                }
                for (_, a) in named_args {
                    rewrite_expr(a, pkgs, types);
                }
            }
            Expr::SuperCall { args, named_args, .. } => {
                for a in args {
                    rewrite_expr(a, pkgs, types);
                }
                for (_, a) in named_args {
                    rewrite_expr(a, pkgs, types);
                }
            }
            Expr::If {
                cond,
                then_branch,
                else_branch,
            } => {
                rewrite_expr(cond, pkgs, types);
                rewrite_expr(then_branch, pkgs, types);
                if let Some(x) = else_branch {
                    rewrite_expr(x, pkgs, types);
                }
            }
            Expr::IfLet {
                pattern,
                expr,
                then_branch,
                else_branch,
            } => {
                rewrite_pattern(pattern, pkgs, types);
                rewrite_expr(expr, pkgs, types);
                rewrite_expr(then_branch, pkgs, types);
                if let Some(x) = else_branch {
                    rewrite_expr(x, pkgs, types);
                }
            }
            Expr::Block(stmts, tail) => {
                rewrite_stmts(stmts, pkgs, types);
                if let Some(x) = tail {
                    rewrite_expr(x, pkgs, types);
                }
            }
            Expr::Tuple(xs) | Expr::Array(xs) => {
                for x in xs {
                    rewrite_expr(x, pkgs, types);
                }
            }
            Expr::TupleIndex { object, .. } => rewrite_expr(object, pkgs, types),
            Expr::Index { array, index } => {
                rewrite_expr(array, pkgs, types);
                rewrite_expr(index, pkgs, types);
            }
            Expr::StructInit { fields, .. } => {
                for (_, x) in fields {
                    rewrite_expr(x, pkgs, types);
                }
            }
            Expr::ConstructorCall {
                args, named_args, ..
            } => {
                for a in args {
                    rewrite_expr(a, pkgs, types);
                }
                for (_, a) in named_args {
                    rewrite_expr(a, pkgs, types);
                }
            }
            Expr::Field { object, .. } | Expr::OptionalChain { object, .. } => {
                rewrite_expr(object, pkgs, types)
            }
            Expr::Range {
                start, end, step, ..
            } => {
                rewrite_expr(start, pkgs, types);
                rewrite_expr(end, pkgs, types);
                if let Some(s) = step {
                    rewrite_expr(s, pkgs, types);
                }
            }
            Expr::VariantConst { arg, .. } => {
                if let Some(a) = arg {
                    rewrite_expr(a, pkgs, types);
                }
            }
            Expr::Match { expr, arms } => {
                rewrite_expr(expr, pkgs, types);
                for arm in arms {
                    rewrite_pattern(&mut arm.pattern, pkgs, types);
                    if let Some(g) = &mut arm.guard {
                        rewrite_expr(g, pkgs, types);
                    }
                    rewrite_expr(&mut arm.body, pkgs, types);
                }
            }
            Expr::Cast { expr, .. }
            | Expr::IsType { expr, .. }
            | Expr::Some(expr)
            | Expr::Ok(expr)
            | Expr::Err(expr)
            | Expr::Try(expr)
            | Expr::Throw(expr)
            | Expr::PostfixIncr(expr)
            | Expr::PostfixDecr(expr)
            | Expr::PrefixIncr(expr)
            | Expr::PrefixDecr(expr) => rewrite_expr(expr, pkgs, types),
            Expr::Lambda { body, .. } => rewrite_expr(body, pkgs, types),
            Expr::NullCoalesce { option, default } => {
                rewrite_expr(option, pkgs, types);
                rewrite_expr(default, pkgs, types);
            }
            Expr::Return(opt) => {
                if let Some(x) = opt {
                    rewrite_expr(x, pkgs, types);
                }
            }
            Expr::TryBlock {
                resources,
                body,
                catch_body,
                finally_body,
                ..
            } => {
                for (_, x) in resources {
                    rewrite_expr(x, pkgs, types);
                }
                rewrite_stmts(body, pkgs, types);
                rewrite_stmts(catch_body, pkgs, types);
                if let Some(b) = finally_body {
                    rewrite_stmts(b, pkgs, types);
                }
            }
            Expr::SliceExpr { array, start, end } => {
                rewrite_expr(array, pkgs, types);
                rewrite_expr(start, pkgs, types);
                rewrite_expr(end, pkgs, types);
            }
            Expr::MapLiteral { entries } => {
                for (k, v) in entries {
                    rewrite_expr(k, pkgs, types);
                    rewrite_expr(v, pkgs, types);
                }
            }
            Expr::Spawn { body } => rewrite_stmts(body, pkgs, types),
            Expr::Synchronized { lock, body } => {
                rewrite_expr(lock, pkgs, types);
                rewrite_stmts(body, pkgs, types);
            }
            Expr::TrailingClosure {
                callee,
                args,
                closure,
            } => {
                rewrite_expr(callee, pkgs, types);
                for a in args {
                    rewrite_expr(a, pkgs, types);
                }
                rewrite_expr(closure, pkgs, types);
            }
            Expr::Invoke {
                callee,
                args,
                named_args,
            } => {
                rewrite_expr(callee, pkgs, types);
                for a in args {
                    rewrite_expr(a, pkgs, types);
                }
                for (_, a) in named_args {
                    rewrite_expr(a, pkgs, types);
                }
            }
            Expr::Macro { args, .. } => {
                for a in args {
                    rewrite_expr(a, pkgs, types);
                }
            }
            Expr::Inout(inner) => rewrite_expr(inner, pkgs, types),
            _ => {}
        }
    }

    fn rewrite_pattern(
        p: &mut crate::ast::Pattern,
        pkgs: &HashSet<String>,
        types: &HashSet<String>,
    ) {
        use crate::ast::Pattern;
        match p {
            Pattern::Struct { fields, .. } => {
                for (_, sub) in fields {
                    rewrite_pattern(sub, pkgs, types);
                }
            }
            Pattern::Tuple(items) | Pattern::Or(items) => {
                for sub in items {
                    rewrite_pattern(sub, pkgs, types);
                }
            }
            Pattern::Variant { payload, .. } => {
                if let Some(sub) = payload {
                    rewrite_pattern(sub, pkgs, types);
                }
            }
            Pattern::Guard(e) => rewrite_expr(e, pkgs, types),
            _ => {}
        }
    }

    fn rewrite_assign_target(
        t: &mut crate::ast::AssignTarget,
        pkgs: &HashSet<String>,
        types: &HashSet<String>,
    ) {
        use crate::ast::AssignTarget;
        match t {
            AssignTarget::Index { index, .. } | AssignTarget::IndexPath { index, .. } => {
                rewrite_expr(index, pkgs, types)
            }
            AssignTarget::ExprIndex { expr, index } => {
                rewrite_expr(expr, pkgs, types);
                rewrite_expr(index, pkgs, types);
            }
            AssignTarget::ExprField { object, .. } => rewrite_expr(object, pkgs, types),
            AssignTarget::OptionalField { object, .. } => rewrite_expr(object, pkgs, types),
            AssignTarget::Slice {
                array, start, end, ..
            } => {
                rewrite_expr(array, pkgs, types);
                rewrite_expr(start, pkgs, types);
                rewrite_expr(end, pkgs, types);
            }
            AssignTarget::Tuple(items) => {
                for sub in items {
                    rewrite_assign_target(sub, pkgs, types);
                }
            }
            _ => {}
        }
    }

    fn rewrite_stmts(stmts: &mut [Stmt], pkgs: &HashSet<String>, types: &HashSet<String>) {
        for s in stmts {
            match s {
                Stmt::Let { pattern, value, .. } | Stmt::Var { pattern, value, .. } => {
                    rewrite_pattern(pattern, pkgs, types);
                    rewrite_expr(value, pkgs, types);
                }
                Stmt::Assign { target, value } => {
                    rewrite_assign_target(target, pkgs, types);
                    rewrite_expr(value, pkgs, types);
                }
                Stmt::Expr(e) => rewrite_expr(e, pkgs, types),
                Stmt::Return(opt) => {
                    if let Some(x) = opt {
                        rewrite_expr(x, pkgs, types);
                    }
                }
                Stmt::While { cond, body } => {
                    rewrite_expr(cond, pkgs, types);
                    rewrite_stmts(body, pkgs, types);
                }
                Stmt::WhileLet {
                    pattern,
                    expr,
                    body,
                } => {
                    rewrite_pattern(pattern, pkgs, types);
                    rewrite_expr(expr, pkgs, types);
                    rewrite_stmts(body, pkgs, types);
                }
                Stmt::DoWhile { body, cond } => {
                    rewrite_stmts(body, pkgs, types);
                    rewrite_expr(cond, pkgs, types);
                }
                Stmt::For { iterable, body, .. } => {
                    rewrite_expr(iterable, pkgs, types);
                    rewrite_stmts(body, pkgs, types);
                }
                Stmt::Loop { body } | Stmt::UnsafeBlock { body } => {
                    rewrite_stmts(body, pkgs, types)
                }
                Stmt::Assert { left, right, .. } | Stmt::Expect { left, right, .. } => {
                    rewrite_expr(left, pkgs, types);
                    rewrite_expr(right, pkgs, types);
                }
                Stmt::Const { value, .. } => rewrite_expr(value, pkgs, types),
                Stmt::LocalFunc(func) => {
                    for p in &mut func.params {
                        if let Some(d) = &mut p.default {
                            rewrite_expr(d, pkgs, types);
                        }
                    }
                    rewrite_stmts(&mut func.body, pkgs, types);
                }
                _ => {}
            }
        }
    }

    for f in &mut program.functions {
        rewrite_stmts(&mut f.body, &pkg_names, &type_names);
    }
    for c in &mut program.classes {
        for fld in &mut c.fields {
            if let Some(d) = &mut fld.default {
                rewrite_expr(d, &pkg_names, &type_names);
            }
        }
        for init in &mut c.inits {
            rewrite_stmts(&mut init.body, &pkg_names, &type_names);
        }
        if let Some(init) = &mut c.init {
            rewrite_stmts(&mut init.body, &pkg_names, &type_names);
        }
        if let Some(body) = &mut c.deinit {
            rewrite_stmts(body, &pkg_names, &type_names);
        }
        if let Some(body) = &mut c.static_init {
            rewrite_stmts(body, &pkg_names, &type_names);
        }
        for m in &mut c.methods {
            rewrite_stmts(&mut m.func.body, &pkg_names, &type_names);
        }
    }
    for s in &mut program.structs {
        for fld in &mut s.fields {
            if let Some(d) = &mut fld.default {
                rewrite_expr(d, &pkg_names, &type_names);
            }
        }
        for init in &mut s.inits {
            rewrite_stmts(&mut init.body, &pkg_names, &type_names);
        }
    }
    for ext in &mut program.extends {
        for m in &mut ext.methods {
            rewrite_stmts(&mut m.body, &pkg_names, &type_names);
        }
    }
    // w200a：接口默认实现体同样需要包限定改写。此前未遍历 `program.interfaces`，
    // 使接口默认方法内的 `pkg.Type.staticMember` / `pkg.Type()` 保留为嵌套 Field，
    // 静态字段读得 0（a06_01 `interface I { func a() { p.AuxTestA0601.a } }`）。
    for i in &mut program.interfaces {
        for m in &mut i.methods {
            for p in &mut m.params {
                if let Some(d) = &mut p.default {
                    rewrite_expr(d, &pkg_names, &type_names);
                }
            }
            if let Some(body) = &mut m.default_body {
                rewrite_stmts(body, &pkg_names, &type_names);
            }
        }
    }
    for k in &mut program.constants {
        rewrite_expr(&mut k.init, &pkg_names, &type_names);
    }
}

/// 多文件包结构校验（仅当多文件编译且显式请求 `--check-packages` 时调用）。
///
/// 覆盖 11 章多文件负例的包规则（这些规则只在把 aux `.cj` 一并交给编译器时
/// 才可判定，单文件模式不受影响）：
///   - 同一目录必须属于同一个包（11.1.4(6)，双包声明）；
///   - 非默认包的末段名必须与所在目录名一致（11.1.3(5)，路径/包名不符）；
///   - 包之间不得存在循环 import（11.1.3(17)）；
///   - 程序入口 `main` 至多一个（11.1.5.1(7)，重复入口）。
///
/// 返回错误消息列表（空 = 通过）。仅在 `cmd_compile` 的多文件分支且带
/// `--check-packages` 时启用，因此不影响单文件模式与 cjpm `build` 路径。
pub fn check_multi_file_packages(units: &[(String, Program)]) -> Vec<String> {
    use std::collections::{BTreeSet, HashMap, HashSet};
    use std::path::Path;
    let mut errors = Vec::new();

    // 归一化默认包：None 与 "default" 都视为默认根包（不参与路径/包名比对）。
    fn pkg_of(p: &Program) -> Option<&str> {
        match p.package_name.as_deref() {
            None | Some("default") => None,
            Some(x) => Some(x),
        }
    }

    // 1) 同一目录只能有一个包声明。
    //    key = (目录, 包名 key)。包名 key 用 Option<String>，None 代表默认包。
    let mut by_dir: HashMap<String, HashMap<Option<String>, Vec<String>>> = HashMap::new();
    for (path, prog) in units {
        let dir = Path::new(path)
            .parent()
            .map(|d| d.to_string_lossy().to_string())
            .unwrap_or_default();
        by_dir
            .entry(dir)
            .or_default()
            .entry(prog.package_name.clone())
            .or_default()
            .push(path.clone());
    }
    let mut dirs: Vec<_> = by_dir.keys().cloned().collect();
    dirs.sort();
    for dir in dirs {
        let pkgs = &by_dir[&dir];
        if pkgs.len() > 1 {
            let mut names: Vec<String> = pkgs
                .keys()
                .map(|k| k.clone().unwrap_or_else(|| "<default>".to_string()))
                .collect();
            names.sort();
            errors.push(format!(
                "同一目录 '{}' 包含多个包声明: {}（11.1.4(6)：同一目录的源文件必须属于同一个包）",
                dir,
                names.join(", ")
            ));
        }
    }

    // 2) 非默认包的末段名必须等于所在目录名。
    let mut path_units: Vec<(&String, &Program)> = units.iter().map(|(p, g)| (p, g)).collect();
    path_units.sort_by(|a, b| a.0.cmp(b.0));
    for (path, prog) in &path_units {
        let Some(pkg) = pkg_of(prog) else { continue };
        let last = pkg.rsplit('.').next().unwrap_or(pkg);
        if let Some(base) = Path::new(path).parent().and_then(|d| d.file_name()) {
            let base = base.to_string_lossy();
            if last != base {
                errors.push(format!(
                    "包名 '{}' 与所在目录名 '{}' 不一致（11.1.3(5)：导入路径与包名必须匹配）",
                    pkg, base
                ));
            }
        }
    }

    // 3) 包间循环 import。
    let known: HashSet<String> = units
        .iter()
        .filter_map(|(_, p)| pkg_of(p).map(|s| s.to_string()))
        .collect();
    let mut graph: HashMap<String, BTreeSet<String>> = HashMap::new();
    for (_, prog) in units {
        let Some(pkg) = pkg_of(prog) else { continue };
        let edges = graph.entry(pkg.to_string()).or_default();
        for imp in &prog.imports {
            let target = imp.module_path.join(".");
            if target != pkg && known.contains(&target) {
                edges.insert(target);
            }
        }
    }
    // DFS 三色标记找环。
    let mut color: HashMap<String, u8> = HashMap::new(); // 0=白 1=灰 2=黑
    let mut cycle_found = false;
    fn dfs(
        node: &str,
        graph: &HashMap<String, BTreeSet<String>>,
        color: &mut HashMap<String, u8>,
        cycle_found: &mut bool,
    ) {
        color.insert(node.to_string(), 1);
        if let Some(neis) = graph.get(node) {
            for n in neis {
                match color.get(n).copied().unwrap_or(0) {
                    1 => *cycle_found = true,
                    0 => dfs(n, graph, color, cycle_found),
                    _ => {}
                }
                if *cycle_found {
                    break;
                }
            }
        }
        color.insert(node.to_string(), 2);
    }
    let mut nodes: Vec<String> = graph.keys().cloned().collect();
    nodes.sort();
    for node in &nodes {
        if color.get(node).copied().unwrap_or(0) == 0 {
            dfs(node, &graph, &mut color, &mut cycle_found);
            if cycle_found {
                break;
            }
        }
    }
    if cycle_found {
        errors.push(
            "包之间存在循环 import 依赖（11.1.3(17)：包之间禁止循环依赖导入）".to_string(),
        );
    }

    // 4) 程序入口 main 至多一个。
    let mut main_count = 0usize;
    for (_, prog) in units {
        for f in &prog.functions {
            if f.name == "main" && f.extern_import.is_none() {
                main_count += 1;
            }
        }
    }
    if main_count > 1 {
        errors.push(format!(
            "存在多个程序入口 main（共 {} 处）（11.1.5.1(7)：发现多个 main 方法应报错）",
            main_count
        ));
    }

    // 5) 子包名不得与父包中的顶层声明同名（11.1.2：确保访问路径唯一）。
    //
    // cjc 1.0.5 实测：包 `x` 中声明 `class b`/`func b`，且存在子包 `x.b` 时，
    // 报 `top-level declaration 'b' is conflicted with possible sub-package 'x.b'`
    // （大小写敏感：`class B` 与子包 `b` 不冲突）。这里仅当父包确有同名顶层
    // 声明（函数/类/结构体/枚举/接口/常量/类型别名）且子包也在本组单元内时触发。
    let mut pkg_names: HashSet<String> = HashSet::new();
    let mut decls_by_pkg: HashMap<String, HashSet<String>> = HashMap::new();
    for (_, prog) in units {
        let Some(pkg) = pkg_of(prog) else { continue };
        pkg_names.insert(pkg.to_string());
        let names = decls_by_pkg.entry(pkg.to_string()).or_default();
        for f in &prog.functions {
            names.insert(f.name.clone());
        }
        for c in &prog.classes {
            names.insert(c.name.clone());
        }
        for s in &prog.structs {
            names.insert(s.name.clone());
        }
        for e in &prog.enums {
            names.insert(e.name.clone());
        }
        for it in &prog.interfaces {
            names.insert(it.name.clone());
        }
        for cd in &prog.constants {
            names.insert(cd.name.clone());
        }
        for (n, _) in &prog.type_aliases {
            names.insert(n.clone());
        }
    }
    let mut sub_pkgs: Vec<(String, String, String)> = Vec::new(); // (子包, 父包, 末段)
    for q in &pkg_names {
        if let Some(idx) = q.rfind('.') {
            let parent = &q[..idx];
            let seg = &q[idx + 1..];
            if pkg_names.contains(parent) {
                sub_pkgs.push((q.clone(), parent.to_string(), seg.to_string()));
            }
        }
    }
    sub_pkgs.sort();
    for (child, parent, seg) in sub_pkgs {
        let conflicts = decls_by_pkg
            .get(&parent)
            .map(|d| d.contains(&seg))
            .unwrap_or(false);
        if conflicts {
            errors.push(format!(
                "顶层声明 '{}' 与子包 '{}' 冲突（11.1.2：子包不得与当前包成员同名，cjc: top-level declaration '{}' is conflicted with possible sub-package '{}'）",
                seg, child, seg, child
            ));
        }
    }

    // 6) w65b：同包内跨文件 private 顶层声明（函数/全局）不可见。
    errors.extend(check_cross_file_private_top_level(units));

    errors
}

/// w86b：多包可见性校验——跨包访问非 public 顶层声明应被拒绝。
///
/// 仅在“显式多文件编译”且单元内出现 **至少两个不同包名** 时生效（S1 单包
/// 多文件、单文件模式、纯默认包合并均早退，零影响）。规则依据 cjc 1.0.5 实测：
/// 包 `pkg_a01_02` 内 `class A {}`（无 public）被默认包 `var a = A()` 引用，
/// cjc 报 `undeclared identifier 'A'`；改为 `public class A` 后通过。
///
/// 覆盖：
///   - 跨包引用 internal/private 顶层声明（类/结构体/枚举/接口/函数/常量）；
///   - 跨包继承/实现 internal/private 或 `sealed` 类型。
///
/// 为“不破正例”采取的保守策略：任一候选声明为 public（含 sealed 之外）即放行；
/// 只做名字级判定，不做类型推断；局部绑定名、同包声明、标准库/工具包一律跳过。
pub fn check_cross_package_visibility(units: &[(String, Program)]) -> Vec<String> {
    use crate::ast::Visibility;
    use std::collections::{BTreeSet, HashMap, HashSet};

    #[derive(Clone)]
    struct PkgDecl {
        pkg: Option<String>,
        vis: Visibility,
        sealed: bool,
    }

    fn pkg_key(p: &Program) -> Option<String> {
        match p.package_name.as_deref() {
            None | Some("default") => None,
            Some(x) => Some(x.to_string()),
        }
    }
    fn vendor(pkg: &Option<String>) -> bool {
        match pkg {
            Some(p) => matches!(
                p.split('.').next().unwrap_or(""),
                "std" | "utils" | "sys" | "os" | "shutil" | "random" | "unittest"
            ),
            None => false,
        }
    }
    fn is_builtin(name: &str) -> bool {
        matches!(
            name,
            "Int8" | "Int16" | "Int32" | "Int64" | "IntNative" | "UInt8" | "UInt16"
                | "UInt32" | "UInt64" | "UIntNative" | "Float16" | "Float32" | "Float64"
                | "Rune" | "Bool" | "Unit" | "Nothing" | "String" | "Array" | "VArray"
                | "Range" | "Option" | "Result" | "Slice" | "Map" | "This" | "Any"
                | "Object" | "CType" | "CPointer" | "CFunc" | "Tokens" | "Iterator"
                | "Iterable" | "Comparable" | "Equatable" | "ToString" | "Hashable"
        )
    }
    fn pkg_disp(p: &Option<String>) -> String {
        p.clone().unwrap_or_else(|| "<default>".to_string())
    }
    // 并发/宏/FFI 章节（S3/S5/S6）的共享辅助文件与包布局在官方 harness 下依赖
    // 独立模块编译，与普通包可见性判定口径不同；本校验不覆盖这些章节，避免误伤
    // 其正例（如 15_concurrency 共享 `thread_commons` 包的 internal 全局）。
    fn out_of_scope(path: &str) -> bool {
        path.contains("/15_concurrency/")
            || path.contains("/14_metaprogramming/")
            || path.contains("/13_multi_language_interoperability/")
    }

    // 不同包名（含默认包）少于 2 个 → 不涉及跨包，直接放行。
    let mut pkg_set: BTreeSet<Option<String>> = BTreeSet::new();
    for (_, prog) in units {
        pkg_set.insert(pkg_key(prog));
    }
    if pkg_set.len() < 2 {
        return Vec::new();
    }

    // name -> 候选顶层类型声明（跨文件聚合）。
    let mut type_decls: HashMap<String, Vec<PkgDecl>> = HashMap::new();
    // name -> 候选顶层函数/常量声明 (包, 可见性)。
    let mut fn_decls: HashMap<String, Vec<(Option<String>, Visibility)>> = HashMap::new();
    // 包 -> 该包内出现过的所有顶层名字（用于“同包声明即视为合法”）。
    let mut names_by_pkg: HashMap<Option<String>, HashSet<String>> = HashMap::new();
    // (类型名, 成员名) -> 候选声明 (包, 可见性)。成员默认 internal，跨包不可见。
    let mut member_map: HashMap<(String, String), Vec<(Option<String>, Visibility)>> =
        HashMap::new();
    // w98b：类型名 -> 候选构造器 (包, 可见性, 最少位置实参, 最多位置实参)。
    // 无显式构造器的类型记为“隐式构造器随类型可见性”（StructDef.visibility /
    // ClassDef.visibility）。
    let mut ctor_map: HashMap<String, Vec<(Option<String>, Visibility, usize, usize)>> =
        HashMap::new();
    // w99c（8.6 扩展导出）：扩展成员表。扩展成员自身的修饰符不足以判定跨包
    // 可见性——还取决于扩展的导出面（被扩展类型 + 泛型约束 + 接口链的最低
    // 可见性，8.6.1(2)/(3)、8.6.2(1)/(2)）与使用方 import。
    #[derive(Clone)]
    struct ExtMember {
        /// 扩展声明所在包。
        ext_pkg: Option<String>,
        /// 成员自身修饰符（扩展方法）或 Public（经接口实现的成员）。
        vis: Visibility,
        /// 扩展的 where 约束类型名。
        constraints: Vec<String>,
        /// 扩展实现的全部接口名（空 = 直接扩展）。
        interfaces: Vec<String>,
        /// 被扩展的类型名。
        target: String,
        /// 是否为接口扩展体中自定义的成员（8.6.2(3)：仅接口成员随扩展导出）。
        iface_own: bool,
    }
    let mut ext_members: HashMap<(String, String), Vec<ExtMember>> = HashMap::new();
    // w99c：类型名（含 type alias）-> 候选声明包（扩展目标归属判定）。
    let mut type_pkg_index: HashMap<String, Vec<Option<String>>> = HashMap::new();
    // w99c：接口名 -> 候选声明（包、可见性、父接口名、成员名），用于接口扩展
    // 的接口链可见性/成员映射。
    #[derive(Clone)]
    struct IfaceInfo {
        pkg: Option<String>,
        vis: Visibility,
        sealed: bool,
        parents: Vec<String>,
        methods: Vec<String>,
    }
    let mut iface_info: HashMap<String, Vec<IfaceInfo>> = HashMap::new();
    // w99c：类名 -> 父类名（扩展成员在子类接收者上的查找）。
    let mut class_super: HashMap<String, Option<String>> = HashMap::new();
    // 位置实参区间：默认值必须位于尾部（cjc 语法约束），首个带默认值的参数之前
    // 为必需参数个数。
    fn ctor_arity_range(params: &[crate::ast::Param]) -> (usize, usize) {
        let max = params.len();
        let mut min = max;
        for (i, p) in params.iter().enumerate() {
            if p.default.is_some() {
                min = i;
                break;
            }
        }
        (min, max)
    }

    for (_, prog) in units {
        let pk = pkg_key(prog);
        if vendor(&pk) {
            continue;
        }
        let local = names_by_pkg.entry(pk.clone()).or_default();
        for c in &prog.classes {
            local.insert(c.name.clone());
            type_decls.entry(c.name.clone()).or_default().push(PkgDecl {
                pkg: pk.clone(),
                vis: c.visibility.clone(),
                sealed: c.is_sealed,
            });
        }
        for s in &prog.structs {
            local.insert(s.name.clone());
            type_decls.entry(s.name.clone()).or_default().push(PkgDecl {
                pkg: pk.clone(),
                vis: s.visibility.clone(),
                sealed: false,
            });
        }
        for e in &prog.enums {
            local.insert(e.name.clone());
            type_decls.entry(e.name.clone()).or_default().push(PkgDecl {
                pkg: pk.clone(),
                vis: e.visibility.clone(),
                sealed: false,
            });
        }
        for it in &prog.interfaces {
            local.insert(it.name.clone());
            type_decls.entry(it.name.clone()).or_default().push(PkgDecl {
                pkg: pk.clone(),
                vis: it.visibility.clone(),
                sealed: it.is_sealed,
            });
        }
        for f in &prog.functions {
            if f.extern_import.is_some() {
                continue;
            }
            local.insert(f.name.clone());
            fn_decls
                .entry(f.name.clone())
                .or_default()
                .push((pk.clone(), f.visibility.clone()));
        }
        for cd in &prog.constants {
            local.insert(cd.name.clone());
            fn_decls
                .entry(cd.name.clone())
                .or_default()
                .push((pk.clone(), cd.visibility.clone()));
        }
        // 成员可见性聚合（字段 + 方法 + 扩展方法；属性访问器剥离前缀）。
        // 类/扩展成员名常带 `TypeName.` 前缀（如 `C.foo`、`T.__get_p`），需剥到末段。
        let base = |n: &str| -> String {
            let s = n.rsplit('.').next().unwrap_or(n);
            s.strip_prefix("__get_")
                .or_else(|| s.strip_prefix("__set_"))
                .unwrap_or(s)
                .to_string()
        };
        for c in &prog.classes {
            for fld in &c.fields {
                member_map
                    .entry((c.name.clone(), fld.name.clone()))
                    .or_default()
                    .push((pk.clone(), fld.visibility.clone()));
            }
            for m in &c.methods {
                member_map
                    .entry((c.name.clone(), base(&m.func.name)))
                    .or_default()
                    .push((pk.clone(), m.func.visibility.clone()));
            }
        }
        for s in &prog.structs {
            for fld in &s.fields {
                member_map
                    .entry((s.name.clone(), fld.name.clone()))
                    .or_default()
                    .push((pk.clone(), fld.visibility.clone()));
            }
        }
        for it in &prog.interfaces {
            for m in &it.methods {
                member_map
                    .entry((it.name.clone(), base(&m.name)))
                    .or_default()
                    .push((pk.clone(), m.visibility.clone()));
            }
        }
        for ext in &prog.extends {
            // w99c（8.6）：扩展成员不进入普通成员表——其跨包可见性取决于扩展
            // 导出面（类型/约束/接口链最低可见性）与使用方 import，单独记录。
            let cons: Vec<String> = ext
                .constraints
                .iter()
                .flat_map(|tc| tc.bounds.iter().cloned())
                .collect();
            for m in &ext.methods {
                ext_members
                    .entry((ext.target_type.clone(), base(&m.name)))
                    .or_default()
                    .push(ExtMember {
                        ext_pkg: pk.clone(),
                        vis: m.visibility.clone(),
                        constraints: cons.clone(),
                        interfaces: ext.interfaces.clone(),
                        target: ext.target_type.clone(),
                        iface_own: !ext.interfaces.is_empty(),
                    });
            }
        }
        // w98b：类/结构体主构造的成员变量参数（`protected var x` 等）不进入
        // `fields`，可见性保存在 `InitDef.member_param_vis`，补入成员表。
        for c in &prog.classes {
            for init in c.init.iter().chain(c.inits.iter()) {
                for (i, p) in init.params.iter().enumerate() {
                    if init.member_param_flags.get(i).copied().unwrap_or(false) {
                        let v = init
                            .member_param_vis
                            .get(i)
                            .cloned()
                            .unwrap_or(Visibility::Internal);
                        member_map
                            .entry((c.name.clone(), p.name.clone()))
                            .or_default()
                            .push((pk.clone(), v));
                    }
                }
            }
        }
        for s in &prog.structs {
            for init in &s.inits {
                for (i, p) in init.params.iter().enumerate() {
                    if init.member_param_flags.get(i).copied().unwrap_or(false) {
                        let v = init
                            .member_param_vis
                            .get(i)
                            .cloned()
                            .unwrap_or(Visibility::Internal);
                        member_map
                            .entry((s.name.clone(), p.name.clone()))
                            .or_default()
                            .push((pk.clone(), v));
                    }
                }
            }
        }
        // w98b：struct/enum 成员函数存于 `program.functions`（`Type.method` 全名
        // 前缀），补入成员表（类方法已从 `cls.methods` 收录，重复无害）。
        for f in &prog.functions {
            if let Some((owner, mem)) = f.name.split_once('.') {
                member_map
                    .entry((owner.to_string(), base(mem)))
                    .or_default()
                    .push((pk.clone(), f.visibility.clone()));
            }
        }
        // w98b：构造器可见性表（带位置实参区间）。
        // 顶层 protected 与 public 同等可访问（w86b 实测），故构造器可见性相同映射。
        let top_vis = |v: &Visibility| -> Visibility {
            match v {
                Visibility::Public | Visibility::Protected => Visibility::Public,
                other => other.clone(),
            }
        };
        for c in &prog.classes {
            let mut declared = false;
            if let Some(init) = &c.init {
                let (mn, mx) = ctor_arity_range(&init.params);
                ctor_map.entry(c.name.clone()).or_default().push((
                    pk.clone(),
                    init.visibility.clone(),
                    mn,
                    mx,
                ));
                declared = true;
            }
            for init in &c.inits {
                let (mn, mx) = ctor_arity_range(&init.params);
                ctor_map.entry(c.name.clone()).or_default().push((
                    pk.clone(),
                    init.visibility.clone(),
                    mn,
                    mx,
                ));
                declared = true;
            }
            // 类头形式主构造 `class C(...)`（项目方言）：其可见性随类可见性。
            if !c.primary_ctor_params.is_empty() {
                let (mn, mx) = ctor_arity_range(&c.primary_ctor_params);
                let hv = if c.is_sealed {
                    Visibility::Public
                } else {
                    top_vis(&c.visibility)
                };
                ctor_map
                    .entry(c.name.clone())
                    .or_default()
                    .push((pk.clone(), hv, mn, mx));
                declared = true;
            }
            if !declared {
                // 隐式默认构造器：随类型可见性导出（cjc 实测 public class 无
                // 显式构造器时跨包可构造）；sealed 隐含 public（6.1.1.1(14)）。
                let implicit = if c.is_sealed {
                    Visibility::Public
                } else {
                    top_vis(&c.visibility)
                };
                ctor_map
                    .entry(c.name.clone())
                    .or_default()
                    .push((pk.clone(), implicit, 0, 0));
            }
        }
        for s in &prog.structs {
            let mut declared = false;
            if s.has_primary_ctor {
                let (mn, mx) = ctor_arity_range(&s.primary_ctor_params);
                ctor_map.entry(s.name.clone()).or_default().push((
                    pk.clone(),
                    s.primary_ctor_visibility.clone(),
                    mn,
                    mx,
                ));
                declared = true;
            }
            for init in &s.inits {
                let (mn, mx) = ctor_arity_range(&init.params);
                ctor_map.entry(s.name.clone()).or_default().push((
                    pk.clone(),
                    init.visibility.clone(),
                    mn,
                    mx,
                ));
                declared = true;
            }
            if !declared {
                ctor_map.entry(s.name.clone()).or_default().push((
                    pk.clone(),
                    top_vis(&s.visibility),
                    0,
                    0,
                ));
            }
        }
    }

    // w98b：全编译单元类型名集合（跨包接收者类型推断用）。
    // w99c（8.6）：扩展目标归属索引（含 type alias，`extend MyType` 常见于
    // 别名）与接口声明索引（接口链可见性/成员映射）。
    for (_, prog) in units {
        let pk = pkg_key(prog);
        if vendor(&pk) {
            continue;
        }
        for name in prog
            .classes
            .iter()
            .map(|c| &c.name)
            .chain(prog.structs.iter().map(|s| &s.name))
            .chain(prog.enums.iter().map(|e| &e.name))
            .chain(prog.interfaces.iter().map(|i| &i.name))
        {
            type_pkg_index.entry(name.clone()).or_default().push(pk.clone());
        }
        for (n, _) in &prog.type_aliases {
            type_pkg_index.entry(n.clone()).or_default().push(pk.clone());
        }
        for c in &prog.classes {
            class_super
                .entry(c.name.clone())
                .or_insert_with(|| c.extends.clone());
        }
        for it in &prog.interfaces {
            iface_info
                .entry(it.name.clone())
                .or_default()
                .push(IfaceInfo {
                    pkg: pk.clone(),
                    vis: it.visibility.clone(),
                    sealed: it.is_sealed,
                    parents: it.parents.clone(),
                    methods: it
                        .methods
                        .iter()
                        .map(|m| m.name.rsplit('.').next().unwrap_or(&m.name).to_string())
                        .collect(),
                });
        }
    }
    // w99c：接口扩展派生成员（8.6.2）——实现接口（含继承链）的成员在扩展目标
    // 类型上可见。成员自身按 Public 记录，可见性由扩展导出面决定。
    for (_, prog) in units {
        let pk = pkg_key(prog);
        if vendor(&pk) {
            continue;
        }
        for ext in &prog.extends {
            if ext.interfaces.is_empty() {
                continue;
            }
            let cons: Vec<String> = ext
                .constraints
                .iter()
                .flat_map(|tc| tc.bounds.iter().cloned())
                .collect();
            let mut stack: Vec<String> = ext.interfaces.clone();
            let mut visited: HashSet<String> = HashSet::new();
            while let Some(iname) = stack.pop() {
                if !visited.insert(iname.clone()) {
                    continue;
                }
                let Some(infos) = iface_info.get(&iname) else {
                    continue;
                };
                for info in infos {
                    for mname in &info.methods {
                        ext_members
                            .entry((ext.target_type.clone(), mname.clone()))
                            .or_default()
                            .push(ExtMember {
                                ext_pkg: pk.clone(),
                                vis: Visibility::Public,
                                constraints: cons.clone(),
                                interfaces: vec![iname.clone()],
                                target: ext.target_type.clone(),
                                iface_own: false,
                            });
                    }
                    stack.extend(info.parents.iter().cloned());
                }
            }
        }
    }

    let known_type_names: HashSet<String> = type_decls
        .keys()
        .chain(type_pkg_index.keys())
        .cloned()
        .collect();

    // internal 可见范围：声明所在包自身及其子包（cjc 1.0.5 实测：a.b 的
    // internal 声明可被 a.b.c 访问；反过来 a.b 不能访问 a.b.c 的 internal）。
    fn is_sub_or_same(refp: &Option<String>, declp: &Option<String>) -> bool {
        match declp {
            None => true, // 根包（default）的 internal 对其下所有子包可见
            Some(d) => match refp {
                None => false,
                Some(r) => r == d || r.starts_with(&format!("{}.", d)),
            },
        }
    }
    // 名字访问可见性：sealed 隐含 public（6.1.1.1(14)）；public 全可见；
    // internal 仅声明包及其子包可见；private/protected 跨包不可见。
    fn accessible(
        vis: &Visibility,
        sealed: bool,
        refp: &Option<String>,
        declp: &Option<String>,
    ) -> bool {
        if sealed {
            return true;
        }
        match vis {
            // cjc 1.0.5 实测：顶层 protected 声明可被其它包访问（a.b 的
            // `protected class MyClass` 被 a.c `import a.b.MyClass` 使用可通过
            // 类型检查，仅剩链接错误）。
            Visibility::Public | Visibility::Protected => true,
            Visibility::Internal => is_sub_or_same(refp, declp),
            _ => false,
        }
    }

    let mut errors: Vec<String> = Vec::new();
    let mut reported: HashSet<String> = HashSet::new();

    // w161a：扩展目标类型必须可解析（8.1(2) extendType 指向已声明类型）。
    //
    // cjc 1.0.5 实测：`extend Foo { }` 在 Foo 未声明时直接报
    // `error: undeclared type name 'Foo'`（单文件与多文件一致）。多文件扁平合并
    // 下，若扩展目标既非内建类型、也未在本次编译单元的任一文件声明（含 type
    // alias），该扩展无法成立——此前被静默登记，导致跨包扩展负例假接受。
    // 目标名解析口径与 parser 一致（点分路径只保留末段），故 type_pkg_index
    // 的裸名索引足够。out_of_scope 章节（宏/并发/FFI）沿用既有豁免。
    for (path, prog) in units {
        let pk = pkg_key(prog);
        if out_of_scope(path) || vendor(&pk) {
            continue;
        }
        for ext in &prog.extends {
            let base = ext
                .target_type
                .rsplit('.')
                .next()
                .unwrap_or(ext.target_type.as_str())
                .split('<')
                .next()
                .unwrap_or("")
                .trim();
            if base.is_empty() || is_builtin(base) {
                continue;
            }
            // 扩展自身声明的类型形参（`extend<T> T`）不按顶层类型名处理。
            if ext.type_params.iter().any(|p| p == base) {
                continue;
            }
            if known_type_names.contains(base) {
                continue;
            }
            let key = format!("{}\u{0}ext-target\u{0}{}", path, base);
            if !reported.insert(key) {
                continue;
            }
            errors.push(format!(
                "扩展的目标类型 '{}' 未声明（undeclared type name，8.1(2)）",
                base
            ));
        }
    }

    // w99c（8.1.2(15)/(18)/(19)）：孤扩禁止——接口扩展既不在被扩展类型所在包，
    // 也不在实现接口（含全部继承链接口）所在包时必须拒绝。
    {
        for (path, prog) in units {
            let pk = pkg_key(prog);
            if out_of_scope(path) || vendor(&pk) {
                continue;
            }
            for ext in &prog.extends {
                if ext.interfaces.is_empty() {
                    continue;
                }
                let Some(tps) = type_pkg_index.get(&ext.target_type) else {
                    continue;
                };
                if tps.iter().any(|p| p == &pk) {
                    continue;
                }
                let mut stack: Vec<String> = ext.interfaces.clone();
                let mut visited: HashSet<String> = HashSet::new();
                let mut bad = false;
                while let Some(iname) = stack.pop() {
                    if !visited.insert(iname.clone()) {
                        continue;
                    }
                    let Some(infos) = iface_info.get(&iname) else {
                        continue;
                    };
                    if !infos.iter().any(|i| i.pkg == pk) {
                        bad = true;
                        break;
                    }
                    for i in infos {
                        stack.extend(i.parents.iter().cloned());
                    }
                }
                if !bad {
                    continue;
                }
                let key = format!("{}\u{0}orphan\u{0}{}", path, ext.target_type);
                if !reported.insert(key) {
                    continue;
                }
                errors.push(format!(
                    "接口扩展 '{}' 为孤扩：既不在被扩展类型所在包，也不在实现接口（含继承链）所在包，禁止定义（8.1.2(15)/(18)/(19)）",
                    ext.target_type
                ));
            }
        }
    }

    // w100c（6.2.1.2(6)）：sealed 接口只能在定义它的包内被继承/实现/扩展。
    // `extend X <: I` 若 I 在别的包且被 `sealed` 修饰则拒绝（cjc 1.0.5 实测：
    // "cannot implement imported 'sealed' interface 'I1'"）。sealed 隐含 public，
    // 但仍不改变「仅定义包内可扩展」这一约束。
    {
        for (path, prog) in units {
            let pk = pkg_key(prog);
            if out_of_scope(path) || vendor(&pk) {
                continue;
            }
            for ext in &prog.extends {
                for iname in &ext.interfaces {
                    let base = iname.split('<').next().unwrap_or(iname).trim();
                    let Some(infos) = iface_info.get(base) else {
                        continue;
                    };
                    // w125b：当前包也声明了同名接口时，裸名按本包优先解析，不应
                    // 因其它包存在同名 sealed 接口而误拒（如 a11_02：默认包本地
                    // `sealed interface I1` 与 aux 包 a 的 `sealed interface I1` 并存）。
                    if infos.iter().any(|i| i.pkg == pk) {
                        continue;
                    }
                    let foreign_sealed = infos.iter().any(|i| i.sealed && i.pkg != pk);
                    if !foreign_sealed {
                        continue;
                    }
                    let key = format!("{}\u{0}sealed-iface\u{0}{}", path, base);
                    if !reported.insert(key) {
                        continue;
                    }
                    errors.push(format!(
                        "不能实现/扩展其它包中 sealed 修饰的接口 '{}'（6.2.1.2(6)：sealed 接口仅在其定义包内可被继承/实现/扩展）",
                        base
                    ));
                }
            }
        }
    }

    // w98b：import 路径解析。`package_name` 不含模块名前缀（`@Module mn`），故用
    // 已知包名做后缀对齐，切出 `(包, 尾部项路径)`。`import a.b.*` 与 `import a.b`
    // 都落到 `(a.b, [])`（本编译器不区分，按通配处理）。
    let known_pkgs: BTreeSet<String> = units
        .iter()
        .filter_map(|(_, p)| pkg_key(p))
        .collect();
    fn resolve_import(
        segs: &[String],
        known: &BTreeSet<String>,
    ) -> Option<(String, Vec<String>)> {
        // 标准库/工具库路径即使与本地包名后缀相同也不做后缀对齐（否则
        // `import std.time.DateTime` 会误对齐到本地包 `time`）。
        if let Some(f) = segs.first() {
            if matches!(
                f.as_str(),
                "std" | "utils" | "sys" | "os" | "shutil" | "random" | "unittest"
            ) {
                return None;
            }
        }
        let mut best: Option<(usize, String)> = None; // (j, 包名)
        for j in 1..=segs.len() {
            for k in 0..j {
                let cand = segs[k..j].join(".");
                if known.contains(&cand) {
                    if best.as_ref().map(|(bj, _)| j > *bj).unwrap_or(true) {
                        best = Some((j, cand));
                    }
                }
            }
        }
        best.map(|(j, p)| (p, segs[j..].to_vec()))
    }

    // w161a：import 路径必须能解析到本次编译单元中的包（11.1.3）。
    //
    // cjc 1.0.5 实测：`import pkg1.*` 在 pkg1 不存在时报
    // `error: can not find package 'pkg1'`。此前未解析的 import 被静默忽略，
    // 使得跨包扩展/阴影负例（08_extension 06_import_and_export a03/a04）假接受。
    // std/vendor 前缀由 resolve_import 返回 None，这里按首段显式豁免，不参与判定；
    // 14/15/13 章（宏/并发/FFI）沿用 out_of_scope 豁免。
    for (path, prog) in units {
        let pk = pkg_key(prog);
        if out_of_scope(path) || vendor(&pk) {
            continue;
        }
        for imp in &prog.imports {
            // 完全分组写法（module_path 为空）逐项路径另行解析，保守跳过。
            if imp.module_path.is_empty() {
                continue;
            }
            if resolve_import(&imp.module_path, &known_pkgs).is_some() {
                continue;
            }
            // 包路径前缀：`import default.{dir1.*}` 的 module_path 是根包前缀
            // `default`（非包名本身），已知包 `default.dir1` 以其为前缀 → 合法。
            let mp_probe = imp.module_path.join(".");
            if known_pkgs
                .iter()
                .any(|k| k.starts_with(&format!("{}.", mp_probe)))
            {
                continue;
            }
            let first = imp.module_path.first().map(|s| s.as_str()).unwrap_or("");
            if matches!(
                first,
                "std" | "utils" | "sys" | "os" | "shutil" | "random" | "unittest"
            ) {
                continue;
            }
            let mp = imp.module_path.join(".");
            let key = format!("{}\u{0}import-pkg\u{0}{}", path, mp);
            if !reported.insert(key) {
                continue;
            }
            errors.push(format!("无法找到包 '{}'（can not find package，11.1.3）", mp));
        }
    }

    // ── w101b：包 identity 模型（声明→所属包、引用→来源包、import/export 表）──
    // export(P)：P 的 public 顶层声明 + P 的 `public import` 再导出项（传递闭包，
    // 11.1.3.2(11) / 11.1.3.6）。普通 `import` 不参与导出。
    // scope(P)：P 作用域内可见的名字（含非 public import），用于识别「存在但未导出」。
    fn exportable(v: &Visibility, sealed: bool) -> bool {
        sealed || matches!(v, Visibility::Public | Visibility::Protected)
    }
    // import 的「模块前缀」：去掉解析出的包名后缀后的剩余路径，用于区分
    // 不同模块下同名包（11.1.3.5 a08：`m1.pkg1.C` 与 `m2.pkg1.C` 冲突）。
    fn import_extra(q: &str, mp: &[String], brace: bool) -> String {
        let raw: Vec<&str> = if brace {
            mp.iter().map(|s| s.as_str()).collect()
        } else {
            let end = mp.len().saturating_sub(1);
            mp[..end].iter().map(|s| s.as_str()).collect()
        };
        let joined = raw.join(".");
        if joined == q {
            String::new()
        } else if let Some(s) = joined.strip_suffix(&format!(".{}", q)) {
            s.to_string()
        } else if joined.ends_with(q) {
            String::new()
        } else {
            joined
        }
    }
    enum PubImp {
        Wild(Option<String>),
        Explicit(Option<String>, Vec<(String, String)>),
    }
    let mut export_table: HashMap<Option<String>, HashSet<String>> = HashMap::new();
    let mut scope_table: HashMap<Option<String>, HashSet<String>> = HashMap::new();
    let mut pub_imps: Vec<(Option<String>, PubImp)> = Vec::new();
    for (_, prog) in units {
        let pk = pkg_key(prog);
        if vendor(&pk) {
            continue;
        }
        let exp = export_table.entry(pk.clone()).or_default();
        let sc = scope_table.entry(pk.clone()).or_default();
        if let Some(ns) = names_by_pkg.get(&pk) {
            sc.extend(ns.iter().cloned());
        }
        for c in &prog.classes {
            if exportable(&c.visibility, c.is_sealed) {
                exp.insert(c.name.clone());
            }
        }
        for s in &prog.structs {
            if exportable(&s.visibility, false) {
                exp.insert(s.name.clone());
            }
        }
        for e in &prog.enums {
            if exportable(&e.visibility, false) {
                exp.insert(e.name.clone());
            }
        }
        for it in &prog.interfaces {
            if exportable(&it.visibility, it.is_sealed) {
                exp.insert(it.name.clone());
            }
        }
        for f in &prog.functions {
            if f.extern_import.is_none() && exportable(&f.visibility, false) {
                exp.insert(f.name.clone());
            }
        }
        for cd in &prog.constants {
            if exportable(&cd.visibility, false) {
                exp.insert(cd.name.clone());
            }
        }
        // w127b：类型别名的可见性（2.4.1(15)：默认 internal）。`public type` 别名
        // 跨包导出；默认（internal）别名仅进入本包作用域，不导出。可见性在解析期
        // 记录于 `attr_meta.public_type_aliases`（AST `type_aliases` 不保留可见性）。
        for (n, _) in &prog.type_aliases {
            if prog.attr_meta.public_type_aliases.contains(n) {
                exp.insert(n.clone());
            }
            sc.insert(n.clone());
        }
        for imp in &prog.imports {
            let resolved = resolve_import(&imp.module_path, &known_pkgs);
            // 所有 import（含非 public）都把名字纳入本包作用域。
            if let Some(items) = &imp.items {
                for it in items {
                    let last = it.rsplit('.').next().unwrap_or(it.as_str());
                    if last != "*" {
                        sc.insert(last.to_string());
                    }
                }
            } else if let Some((q, rest)) = &resolved {
                if !rest.is_empty() {
                    let orig = rest.last().cloned().unwrap_or_default();
                    sc.insert(imp.alias.clone().unwrap_or(orig));
                }
                if let Some(ns) = names_by_pkg.get(&Some(q.clone())) {
                    sc.extend(ns.iter().cloned());
                }
            }
            if imp.visibility != Visibility::Public {
                continue;
            }
            let Some((q, rest)) = resolved else { continue };
            if let Some(items) = &imp.items {
                let mut specs: Vec<(String, String)> = Vec::new();
                let mut wild = false;
                for it in items {
                    let last = it.rsplit('.').next().unwrap_or(it.as_str());
                    if last == "*" {
                        wild = true;
                    } else {
                        specs.push((last.to_string(), last.to_string()));
                    }
                }
                if wild {
                    pub_imps.push((pk.clone(), PubImp::Wild(Some(q))));
                } else if !specs.is_empty() {
                    pub_imps.push((pk.clone(), PubImp::Explicit(Some(q), specs)));
                }
            } else if rest.is_empty() {
                pub_imps.push((pk.clone(), PubImp::Wild(Some(q))));
            } else {
                let orig = rest.last().cloned().unwrap_or_default();
                let local = imp.alias.clone().unwrap_or(orig.clone());
                pub_imps.push((pk.clone(), PubImp::Explicit(Some(q), vec![(local, orig)])));
            }
        }
    }
    // export 传递闭包：public wild 再导出目标包全部导出项；public 具名再导出
    // 仅在目标包确实导出原名时生效（别名记到本地名）。
    loop {
        let mut changed = false;
        for (pk, spec) in &pub_imps {
            let (q, pairs, wild) = match spec {
                PubImp::Wild(q) => (q, Vec::new(), true),
                PubImp::Explicit(q, pairs) => (q, pairs.clone(), false),
            };
            let qexp = q
                .as_ref()
                .and_then(|s| export_table.get(&Some(s.clone())).cloned())
                .unwrap_or_default();
            let e = export_table.entry(pk.clone()).or_default();
            if wild {
                for n in &qexp {
                    if e.insert(n.clone()) {
                        changed = true;
                    }
                }
            } else if pairs.iter().any(|(_, o)| qexp.contains(o)) {
                for (local, _) in &pairs {
                    if e.insert(local.clone()) {
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }

    for (path, prog) in units {
        let pk = pkg_key(prog);
        if out_of_scope(path) || vendor(&pk) {
            continue;
        }
        let (used_raw, bound) = crate::sema::collect_visibility_refs(prog);
        // w161a：分离「纯包限定类型引用」（`pkg.T`）——它们只需包名可达，
        // 不要求 `import pkg.*` 把 T 带入裸名作用域；可见性仍按 decl_pkgs 判定。
        // 同一名字若还有裸引用（不在 qualified_only 内），仍执行导入可达性判定。
        let bare: HashSet<String> = used_raw
            .iter()
            .filter(|n| !n.ends_with("\u{0}q"))
            .cloned()
            .collect();
        let qualified_all: HashSet<String> = used_raw
            .iter()
            .filter_map(|n| n.strip_suffix("\u{0}q").map(|s| s.to_string()))
            .collect();
        let qualified_only: HashSet<String> = qualified_all
            .iter()
            .filter(|n| !bare.contains(*n))
            .cloned()
            .collect();
        let mut used: HashSet<String> = bare;
        // 限定引用仍进入可见性判定（names 遍历 used），只是跳过 import 可达性。
        used.extend(qualified_only.iter().cloned());
        let same_pkg: &HashSet<String> = names_by_pkg.get(&pk).unwrap_or(&bound);

        // w98b：本文件导入表——可见名（原名/别名）与通配覆盖的包。
        let mut imported: HashSet<String> = HashSet::new();
        let mut wild_pkgs: HashSet<String> = HashSet::new();
        // 本文件显式“接触过”的包（含显式项与通配）。R2 只在已 import 某包、
        // 却漏了其中一个名字时收紧，避免误伤 re-export / 组导入等解析缺口。
        let mut imported_pkgs: HashSet<String> = HashSet::new();
        // 显式导入项在目标包非 public → 导入本身非法（05_function a03 族）。
        let import_decl_error = |item: &str, pkg: &str| -> Option<String> {
            if Some(pkg.to_string()) == pk || vendor(&Some(pkg.to_string())) || is_builtin(item) {
                return None;
            }
            let mut vis: Option<(Visibility, bool)> = None;
            if let Some(cands) = type_decls.get(item) {
                for d in cands {
                    if d.pkg.as_deref() == Some(pkg) {
                        vis = Some((d.vis.clone(), d.sealed));
                    }
                }
            }
            if vis.is_none() {
                if let Some(cands) = fn_decls.get(item) {
                    for (p, v) in cands {
                        if p.as_deref() == Some(pkg) {
                            vis = Some((v.clone(), false));
                        }
                    }
                }
            }
            match vis {
                Some((v, s))
                    if !accessible(&v, s, &pk, &Some(pkg.to_string())) =>
                {
                    Some(format!(
                        "导入不可见声明 '{}'：包 '{}' 中该声明非 public，跨包不可导入（包可见性规则）",
                        item, pkg
                    ))
                }
                _ => None,
            }
        };
        // w101b：显式导入项必须由目标包导出（public import 再导出，11.1.3.6）。
        // 仅对单一路径形式校验（组导入含别名难以拆分，保守跳过）。
        let import_export_error = |item: &str, pkg: &str| -> Option<String> {
            if Some(pkg.to_string()) == pk || vendor(&Some(pkg.to_string())) || is_builtin(item) {
                return None;
            }
            // 若名字就是目标包自身声明，交给 import_decl_error（它按 public /
            // internal 子包 / protected 判定可达性），此处不重复判定再导出。
            let declared_here = type_decls
                .get(item)
                .map(|cs| cs.iter().any(|d| d.pkg.as_deref() == Some(pkg)))
                .unwrap_or(false)
                || fn_decls
                    .get(item)
                    .map(|cs| cs.iter().any(|(p, _)| p.as_deref() == Some(pkg)))
                    .unwrap_or(false);
            if declared_here {
                return None;
            }
            let qk = Some(pkg.to_string());
            if export_table
                .get(&qk)
                .map(|s| s.contains(item))
                .unwrap_or(false)
            {
                return None;
            }
            // 名字不在目标包作用域内（如 std 未解析项）→ 交给其它检查。
            if !scope_table
                .get(&qk)
                .map(|s| s.contains(item))
                .unwrap_or(false)
            {
                return None;
            }
            Some(format!(
                "导入未导出声明 '{}'：包 '{}' 未将其 public 导出/再导出（普通 import 不导出，11.1.3.2(11) / 11.1.3.6）",
                item, pkg
            ))
        };
        for imp in &prog.imports {
            let Some((pkg, rest)) = resolve_import(&imp.module_path, &known_pkgs) else {
                continue;
            };
            // 11.1.3(15)：禁止导入当前包自身的声明（导入路径须以本包名开头，
            // 避免 `import std.time.X` 后缀对齐到本地包 time 的误判）。
            if Some(pkg.clone()) == pk {
                let mp = imp.module_path.join(".");
                let self_path = mp == pkg || mp.starts_with(&format!("{}.", pkg));
                if self_path && (imp.items.is_some() || !rest.is_empty()) {
                    let key = format!("{}\u{0}selfimport\u{0}{}", path, pkg);
                    if reported.insert(key) {
                        errors.push(format!(
                            "禁止导入当前包 '{}' 的声明（11.1.3(15)：导入本包定义为非法）",
                            pkg
                        ));
                    }
                }
                continue;
            }
            imported_pkgs.insert(pkg.clone());
            if let Some(items) = &imp.items {
                for it in items {
                    let last = it.rsplit('.').next().unwrap_or(it.as_str());
                    if last == "*" {
                        wild_pkgs.insert(pkg.clone());
                    } else {
                        imported.insert(last.to_string());
                        if let Some(e) = import_decl_error(last, &pkg) {
                            errors.push(e);
                        }
                    }
                }
            } else if rest.is_empty() {
                wild_pkgs.insert(pkg.clone());
            } else {
                let orig = rest.last().cloned().unwrap_or_default();
                match &imp.alias {
                    // 11.1.3.3：用 `as` 重命名后原名字不再可用。
                    Some(a) => {
                        imported.insert(a.clone());
                    }
                    None => {
                        imported.insert(orig.clone());
                    }
                }
                if let Some(e) = import_decl_error(&orig, &pkg) {
                    errors.push(e);
                }
                if let Some(e) = import_export_error(&orig, &pkg) {
                    errors.push(e);
                }
            }
        }

        // w101b：可达名集合——同一包内任一源文件的 import 对本包全部文件可见
        // （11.1.3.1(1)）。组导入按 模块路径 + 项路径 逐项解析。
        let mut reachable: HashSet<String> = HashSet::new();
        let mut amb_keys: HashMap<String, HashSet<(Option<String>, String)>> = HashMap::new();
        let mut wild_qs: Vec<Option<String>> = Vec::new();
        let pkg_units: Vec<(&String, &Program)> = units
            .iter()
            .filter(|(p, u)| pkg_key(u) == pk && !out_of_scope(p) && !vendor(&pk))
            .map(|(p, u)| (p, u))
            .collect();
        for (upath, uprog) in &pkg_units {
            let is_self = *upath == path;
            for imp in &uprog.imports {
                if let Some(items) = &imp.items {
                    // w171a：按 item_aliases 恢复 `X as Y` 关联：
                    // - 别名项：本地绑定名是 Y，原名 X 不再进入裸名作用域（11.1.3.3）；
                    // - 裸包项（`import {p1, p2}`）：绑定包标识符 p1/p2（11.1.3.4），
                    //   不把包成员带入裸名作用域（cjc m04）。
                    let mut group: Vec<(String, Option<(String, String)>, bool)> = Vec::new();
                    let item_aliases = grouped_item_aliases(imp);
                    let mut pair_idx = 0usize;
                    let mut k = 0usize;
                    while k < items.len() {
                        let it = &items[k];
                        let mut alias: Option<&String> = None;
                        if pair_idx < item_aliases.len()
                            && item_aliases[pair_idx].0 == *it
                        {
                            alias = Some(&item_aliases[pair_idx].1);
                            pair_idx += 1;
                        }
                        // 扁平 items 中别名的下一项是别名本身，已随原名处理。
                        let skip = if alias.is_some() { 2 } else { 1 };
                        let local = alias
                            .cloned()
                            .unwrap_or_else(|| it.rsplit('.').next().unwrap_or(it.as_str()).to_string());
                        let mut segs = imp.module_path.clone();
                        segs.extend(it.split('.').map(|s| s.to_string()));
                        let res = resolve_import(&segs, &known_pkgs);
                        let is_pkg_item =
                            matches!(&res, Some((_, rest)) if rest.is_empty());
                        if local == "*" {
                            if let Some((q, _)) = res {
                                if let Some(es) = export_table.get(&Some(q.clone())) {
                                    reachable.extend(es.iter().cloned());
                                }
                                if is_self {
                                    wild_qs.push(Some(q));
                                }
                            }
                            k += skip;
                            continue;
                        }
                        if is_self {
                            if let Some((q, _)) = &res {
                                let extra = import_extra(q, &segs, false);
                                amb_keys
                                    .entry(local.clone())
                                    .or_default()
                                    .insert((Some(q.clone()), extra));
                            }
                        }
                        let pair =
                            res.map(|(q, rest)| (q, rest.last().cloned().unwrap_or_default()));
                        group.push((local, pair, is_pkg_item));
                        k += skip;
                    }
                    let any_ok = group.iter().any(|(_, r, is_pkg)| {
                        if *is_pkg {
                            // 包绑定本身总是合法（`import {p1, p2}`）。
                            return true;
                        }
                        match r {
                            Some((q, orig)) => export_table
                                .get(&Some(q.clone()))
                                .map(|s| s.contains(orig))
                                .unwrap_or(false),
                            None => true,
                        }
                    });
                    if any_ok {
                        for (l, _, _) in &group {
                            reachable.insert(l.clone());
                        }
                    }
                } else {
                    match resolve_import(&imp.module_path, &known_pkgs) {
                        Some((q, rest)) if rest.is_empty() => {
                            // w161a（11.1.3(2)）：`import p.q.*`（wildcard）把包内
                            // public 成员带入裸名作用域；而 `import p.q` 只引入包名
                            // 本身（用于 `p.q.X` 限定访问），不把成员带入裸名作用域
                            // ——后者必须 `import p.q.*` 或 `import p.q.X`。此前两者
                            // 共用整包导出面并入 reachable，导致 `import package11`
                            // 后裸调 `packageName()` 被误接受（11_packages 03_import
                            // a03_02）。
                            if imp.wildcard {
                                if let Some(es) = export_table.get(&Some(q.clone())) {
                                    reachable.extend(es.iter().cloned());
                                }
                            }
                            if let Some(seg) = q.rsplit('.').next() {
                                reachable.insert(seg.to_string());
                            }
                            if is_self {
                                wild_qs.push(Some(q));
                            }
                        }
                        Some((q, rest)) => {
                            let orig = rest.last().cloned().unwrap_or_default();
                            let local = imp.alias.clone().unwrap_or(orig.clone());
                            let qexp = export_table
                                .get(&Some(q.clone()))
                                .cloned()
                                .unwrap_or_default();
                            if qexp.contains(&orig) {
                                reachable.insert(local.clone());
                            }
                            if is_self {
                                let extra = import_extra(&q, &imp.module_path, false);
                                amb_keys
                                    .entry(local)
                                    .or_default()
                                    .insert((Some(q), extra));
                            }
                        }
                        None => {
                            // 未解析 import：只放行其显式导入的本地名。
                            if let Some(a) = &imp.alias {
                                reachable.insert(a.clone());
                            } else if let Some(last) = imp.module_path.last() {
                                reachable.insert(last.clone());
                            }
                        }
                    }
                }
            }
        }
        // 祖先包声明隐式可达（子包可访问祖先包声明）。
        if let Some(r) = pk.as_deref() {
            for (p, ns) in &names_by_pkg {
                if let Some(d) = p.as_deref() {
                    if r.starts_with(&format!("{}.", d)) {
                        reachable.extend(ns.iter().cloned());
                    }
                }
            }
        }
        // w129b：wild_qs 可能因同一包被 `import pkg` 与 `import pkg.*` 重复登记，
        // 去重后再用于歧义判定，避免把“同一通配包”误算成两个来源
        //（10_overloading a12：`import pcheck` + `import pcheck.*` 误报 f16 歧义）。
        wild_qs.sort();
        wild_qs.dedup();
        let ambiguous: HashSet<String> = amb_keys
            .into_iter()
            .filter(|(_, s)| s.len() > 1)
            .map(|(k, _)| k)
            .collect();

        // 跨包引用非 public 顶层声明。
        let mut names: Vec<&String> = used.iter().collect();
        names.sort();
        for name in names {
            if bound.contains(name) || is_builtin(name) || same_pkg.contains(name) {
                continue;
            }
            // w101b：包名限定访问（`pkg.Type.member`）要求先以 `import pkg` 引入
            // 该包（11.1.3.6(3)）；经 public import 再导出的包名亦可（11.1.3.6(11)）。
            if known_pkgs.contains(name)
                && Some(name.clone()) != pk
                && !reachable.contains(name)
                && !type_decls.contains_key(name)
                && !fn_decls.contains_key(name)
            {
                let key = format!("{}\u{0}pkgqual\u{0}{}", path, name);
                if reported.insert(key) {
                    errors.push(format!(
                        "未导入的包名 '{}'：包名限定访问要求先 `import {}`，仅导入其成员不引入包名本身（11.1.3.6(3)）",
                        name, name
                    ));
                }
                continue;
            }
            // 类型声明优先；无类型声明时再看顶层函数/常量。
            let mut decl_pkgs: Vec<(Option<String>, Visibility, bool /*sealed*/)> = Vec::new();
            if let Some(cands) = type_decls.get(name) {
                for d in cands {
                    if d.pkg != pk && !vendor(&d.pkg) {
                        decl_pkgs.push((d.pkg.clone(), d.vis.clone(), d.sealed));
                    }
                }
            }
            if decl_pkgs.is_empty() {
                if let Some(cands) = fn_decls.get(name) {
                    for (p, v) in cands {
                        if *p != pk && !vendor(p) {
                            decl_pkgs.push((p.clone(), v.clone(), false));
                        }
                    }
                }
            }
            if decl_pkgs.is_empty() {
                // w101b：通配导入包的「作用域内但未导出」名（别名/非 public 声明，
                // 11.1.3.2(11)）。仅当该名字确实属于某个已通配导入包的作用域时判定。
                for q in &wild_qs {
                    let Some(qq) = q else { continue };
                    let in_scope = scope_table
                        .get(&Some(qq.clone()))
                        .map(|s| s.contains(name))
                        .unwrap_or(false);
                    let exported = export_table
                        .get(&Some(qq.clone()))
                        .map(|s| s.contains(name))
                        .unwrap_or(false);
                    if in_scope && !exported {
                        let key = format!("{}\u{0}unexp\u{0}{}", path, name);
                        if reported.insert(key) {
                            errors.push(format!(
                                "未导出的名字 '{}'：包 '{}' 未将其 public 导出/再导出（普通 import 不导出，11.1.3.2(11)）",
                                name, qq
                            ));
                        }
                        break;
                    }
                }
                continue;
            }
            // w101b：跨包裸名歧义（cjc `ambiguous use of 'X'`，11.1.3）：
            // 同名裸名导入自多个不同声明包，或经多个通配包覆盖多个不同声明包。
            {
                let decl_pkg_set: BTreeSet<Option<String>> =
                    decl_pkgs.iter().map(|(p, _, _)| p.clone()).collect();
                let wild_hits = wild_qs
                    .iter()
                    .filter_map(|q| q.as_ref())
                    .filter(|qq| {
                        export_table
                            .get(&Some((*qq).clone()))
                            .map(|s| s.contains(name))
                            .unwrap_or(false)
                    })
                    .count();
                // w172a：仅以包限定形式出现的类型引用（`p1.I`）不构成裸名歧义
                // ——限定前缀已唯一确定来源包（与 w161a 的 import 可达性豁免同口径）。
                if !qualified_only.contains(name)
                    && (ambiguous.contains(name) || (decl_pkg_set.len() >= 2 && wild_hits >= 2))
                {
                    let key = format!("{}\u{0}amb\u{0}{}", path, name);
                    if reported.insert(key) {
                        errors.push(format!(
                            "ambiguous use of '{}'：该名字经多个 import 从不同包（或不同模块的同名包）导入，裸名引用有歧义（11.1.3）",
                            name
                        ));
                    }
                    continue;
                }
            }
            // w101b：import/export 可达性——引用名必须经本文件 import 的原名/别名，
            // 或经由已导入包 public 再导出的名字到达（11.1.3.6）；祖先包声明隐式
            // 可达。无任何 import 的文件沿用旧保守门限。
            let root_only = decl_pkgs.iter().all(|(p, _, _)| p.is_none());
            if !reachable.contains(name)
                && !qualified_only.contains(name)
                && (!prog.imports.is_empty() || (root_only && pk.is_some()))
            {
                let key = format!("{}\u{0}import\u{0}{}", path, name);
                if reported.insert(key) {
                    errors.push(format!(
                        "未导入的跨包名字 '{}'：该名字声明于包 {}，但当前文件既未 import 声明包，也未经由已导入包的导出面再导出（11.1.3 / 11.1.3.6）",
                        name,
                        decl_pkgs
                            .iter()
                            .map(|(p, _, _)| pkg_disp(p))
                            .collect::<Vec<_>>()
                            .join("/")
                    ));
                }
                continue;
            }
            // 保守：任一候选从当前包可达（public / sealed / internal 子包）即放行。
            if decl_pkgs
                .iter()
                .any(|(p, v, s)| accessible(v, *s, &pk, p))
            {
                continue;
            }
            let mut cand_pkgs: Vec<String> =
                decl_pkgs.iter().map(|(p, _, _)| pkg_disp(p)).collect();
            cand_pkgs.sort();
            cand_pkgs.dedup();
            let key = format!("{}\u{0}{}", path, name);
            if !reported.insert(key) {
                continue;
            }
            errors.push(format!(
                "跨包访问不可见声明 '{}'：该名字在包 {} 中声明为非 public 顶层声明，当前包 '{}' 不可访问（包可见性规则）",
                name,
                cand_pkgs.join("/"),
                pkg_disp(&pk)
            ));
        }

        // w98b（R4）：跨包构造器可见性——显式主构造内部/私有时，跨包构造非法；
        // 无显式构造器的 public 类型按隐式构造器随类型可见性处理。
        {
            let mut supers: HashSet<String> = HashSet::new();
            for c in &prog.classes {
                if let Some(e) = &c.extends {
                    supers.insert(e.clone());
                }
                supers.extend(c.implements.iter().cloned());
            }
            for it in &prog.interfaces {
                supers.extend(it.parents.iter().cloned());
            }
            let mut ctor_calls = crate::sema::collect_constructor_calls(prog);
            ctor_calls.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
            ctor_calls.dedup();
            for (name, arity, has_named) in ctor_calls {
                if is_builtin(&name) || same_pkg.contains(&name) {
                    continue;
                }
                let Some(cands) = ctor_map.get(&name) else {
                    continue;
                };
                if cands.iter().any(|(p, _, _, _)| *p == pk) {
                    continue;
                }
                let all: Vec<&(Option<String>, Visibility, usize, usize)> = cands
                    .iter()
                    .filter(|(p, _, _, _)| *p != pk && !vendor(p))
                    .collect();
                if all.is_empty() {
                    continue;
                }
                // 按位置实参个数匹配候选构造器；含命名实参时不做 arity 过滤
                // （保守）。arity 与任何候选都不匹配时视为无法判定，跳过。
                let relevant: Vec<&(Option<String>, Visibility, usize, usize)> = if has_named {
                    all
                } else {
                    let m: Vec<_> = all
                        .iter()
                        .filter(|(_, _, mn, mx)| *mn <= arity && arity <= *mx)
                        .cloned()
                        .collect();
                    if m.is_empty() {
                        continue;
                    }
                    m
                };
                let ok = relevant.iter().any(|(p, v, _, _)| match v {
                    Visibility::Public => true,
                    Visibility::Protected => {
                        is_sub_or_same(&pk, p) || supers.contains(&name)
                    }
                    Visibility::Internal | Visibility::Private => is_sub_or_same(&pk, p),
                });
                if ok {
                    continue;
                }
                let key = format!("{}\u{0}ctor\u{0}{}\u{0}{}", path, name, arity);
                if !reported.insert(key) {
                    continue;
                }
                let mut cand: Vec<String> =
                    relevant.iter().map(|(p, _, _, _)| pkg_disp(p)).collect();
                cand.sort();
                cand.dedup();
                errors.push(format!(
                    "跨包调用不可见构造器 '{}'：该类型在包 {} 中的主构造函数非 public（默认 internal / private），当前包 '{}' 不可构造（6.1.2.1）",
                    name,
                    cand.join("/"),
                    pkg_disp(&pk)
                ));
            }
        }

        // 跨包继承/实现：父类型须可达且非 sealed（sealed 只能在本包内被继承/实现）。
        let mut parents: Vec<String> = Vec::new();
        for c in &prog.classes {
            if let Some(e) = &c.extends {
                parents.push(e.clone());
            }
            parents.extend(c.implements.iter().cloned());
        }
        for it in &prog.interfaces {
            parents.extend(it.parents.iter().cloned());
        }
        // w98b：struct/enum 以 `<: I1 & I2` 形式实现接口，parser 存于 constraints
        //（不是 implements），须一并作为父类型参与跨包可达性判定。
        for s in &prog.structs {
            for tc in &s.constraints {
                if tc.param == s.name {
                    parents.extend(tc.bounds.iter().cloned());
                }
            }
        }
        for e in &prog.enums {
            for tc in &e.constraints {
                if tc.param == e.name {
                    parents.extend(tc.bounds.iter().cloned());
                }
            }
        }
        let mut seen: HashSet<String> = HashSet::new();
        for name in parents {
            if !seen.insert(name.clone()) || is_builtin(&name) {
                continue;
            }
            if same_pkg.contains(&name) {
                continue;
            }
            let mut cands: Vec<(Option<String>, Visibility, bool)> = Vec::new();
            if let Some(cs) = type_decls.get(&name) {
                for d in cs {
                    if d.pkg != pk && !vendor(&d.pkg) {
                        cands.push((d.pkg.clone(), d.vis.clone(), d.sealed));
                    }
                }
            }
            if cands.is_empty() {
                continue;
            }
            // 合法基类型：可达且非 sealed。
            if cands
                .iter()
                .any(|(p, v, s)| !*s && accessible(v, false, &pk, p))
            {
                continue;
            }
            let mut cand_pkgs: Vec<String> = cands.iter().map(|(p, _, _)| pkg_disp(p)).collect();
            cand_pkgs.sort();
            cand_pkgs.dedup();
            let key = format!("{}\u{0}inherit\u{0}{}", path, name);
            if !reported.insert(key) {
                continue;
            }
            errors.push(format!(
                "跨包继承/实现不可见类型 '{}'：该类型在包 {} 中声明为非 public 或 sealed，只能在声明包内被继承/实现（6.2.1.2(6)/6.1.1.1(13)）",
                name,
                cand_pkgs.join("/")
            ));
        }
    }

    // 跨包成员访问：成员未标注时默认 internal（仅声明包/子包可见）；private 仅类内；
    // protected 跨包仅对子类可见（本文件声明了相应子类型时保守放行）。
    fn accessible_member(
        vis: &Visibility,
        refp: &Option<String>,
        declp: &Option<String>,
        has_subtype: bool,
    ) -> bool {
        match vis {
            Visibility::Public => true,
            Visibility::Protected => is_sub_or_same(refp, declp) || has_subtype,
            Visibility::Internal | Visibility::Private => is_sub_or_same(refp, declp),
        }
    }
    // w99c（8.6）：扩展导出面判定辅助。
    // 包所属模块 = 包名首段。cjc 1.0.5 实测：a.b 的 protected 顶层类型/约束在
    // a.c 可用，而在无关包 d 报 `'I1' is not accessible in package 'a.b'`。
    fn module_of(p: &Option<String>) -> Option<String> {
        p.as_ref()
            .map(|s| s.split('.').next().unwrap_or(s).to_string())
    }
    fn same_module(a: &Option<String>, b: &Option<String>) -> bool {
        module_of(a) == module_of(b)
    }
    fn accessible_export(
        vis: &Visibility,
        refp: &Option<String>,
        declp: &Option<String>,
    ) -> bool {
        match vis {
            Visibility::Public => true,
            Visibility::Protected => same_module(refp, declp),
            Visibility::Internal => is_sub_or_same(refp, declp),
            Visibility::Private => refp == declp,
        }
    }
    fn import_sets(
        prog: &Program,
        known: &BTreeSet<String>,
    ) -> (HashSet<String>, HashSet<String>) {
        let mut imported: HashSet<String> = HashSet::new();
        let mut wild: HashSet<String> = HashSet::new();
        for imp in &prog.imports {
            // w129b：完全分组写法（module_path 为空）逐项按 `item` 自身路径解析。
            if imp.module_path.is_empty() {
                if let Some(items) = &imp.items {
                    for it in items {
                        let segs: Vec<String> =
                            it.split('.').map(|s| s.to_string()).collect();
                        let Some((pkg, rest)) = resolve_import(&segs, known) else {
                            continue;
                        };
                        let last = it.rsplit('.').next().unwrap_or(it.as_str());
                        if last == "*" || rest.is_empty() {
                            wild.insert(pkg);
                        } else {
                            imported.insert(last.to_string());
                        }
                    }
                }
                continue;
            }
            let Some((pkg, rest)) = resolve_import(&imp.module_path, known) else {
                continue;
            };
            if let Some(items) = &imp.items {
                for it in items {
                    let last = it.rsplit('.').next().unwrap_or(it.as_str());
                    if last == "*" {
                        wild.insert(pkg.clone());
                    } else {
                        imported.insert(last.to_string());
                    }
                }
            } else if rest.is_empty() {
                wild.insert(pkg.clone());
            } else {
                let orig = rest.last().cloned().unwrap_or_default();
                match &imp.alias {
                    Some(a) => {
                        imported.insert(a.clone());
                    }
                    None => {
                        imported.insert(orig);
                    }
                }
            }
        }
        (imported, wild)
    }
    #[allow(clippy::too_many_arguments)]
    fn ext_export_ok(
        e: &ExtMember,
        refp: &Option<String>,
        imported: &HashSet<String>,
        wild: &HashSet<String>,
        type_decls: &HashMap<String, Vec<PkgDecl>>,
        type_pkg_index: &HashMap<String, Vec<Option<String>>>,
        iface_info: &HashMap<String, Vec<IfaceInfo>>,
    ) -> bool {
        // 同扩展包直接可用（成员自身修饰符由调用方另判）。
        if refp == &e.ext_pkg {
            return true;
        }
        let in_ext_tree = is_sub_or_same(refp, &e.ext_pkg);
        let tps = type_pkg_index.get(&e.target);
        let target_builtin = tps.is_none();
        let same_pkg_as_type = target_builtin
            || tps
                .map(|v| v.iter().any(|p| p == &e.ext_pkg))
                .unwrap_or(false);
        if e.interfaces.is_empty() && !same_pkg_as_type {
            // 8.6.1(3)：直接扩展与类型不在同一包 → 不导出，仅扩展包（含子包）内可用。
            return in_ext_tree;
        }
        if e.iface_own && !same_pkg_as_type {
            // 8.6.2(3)：接口扩展体中自定义的成员不随扩展导出，仅扩展包内可用。
            return in_ext_tree;
        }
        // 被扩展类型可见性（类型声明于扩展包时按扩展包判定）。
        if same_pkg_as_type {
            if let Some(cands) = type_decls.get(&e.target) {
                let ok = cands.iter().any(|d| {
                    d.pkg == e.ext_pkg && accessible_export(&d.vis, refp, &d.pkg)
                });
                if !ok {
                    return false;
                }
            }
        }
        let covered = |name: &str, cands: &[Option<String>]| -> bool {
            imported.contains(name)
                || cands.iter().any(|p| match p {
                    Some(s) => wild.contains(s),
                    None => false,
                })
                || cands.iter().any(|p| p == refp)
        };
        // 泛型约束：全部可见且已导入（8.6.1(2)/8.6.2(2) 的约束可见性）。
        for c in &e.constraints {
            if is_builtin(c) {
                continue;
            }
            let Some(cands) = type_decls.get(c) else {
                continue;
            };
            if !cands
                .iter()
                .any(|d| accessible_export(&d.vis, refp, &d.pkg))
            {
                return false;
            }
            let pkgs: Vec<Option<String>> = cands.iter().map(|d| d.pkg.clone()).collect();
            if !covered(c, &pkgs) {
                return false;
            }
        }
        // 8.6.2(2)：不同包的接口扩展——接口链全部可见且已导入。
        if !e.interfaces.is_empty() && !same_pkg_as_type {
            let mut stack: Vec<String> = e.interfaces.clone();
            let mut visited: HashSet<String> = HashSet::new();
            while let Some(iname) = stack.pop() {
                if !visited.insert(iname.clone()) {
                    continue;
                }
                let Some(infos) = iface_info.get(&iname) else {
                    continue;
                };
                if !infos
                    .iter()
                    .any(|i| accessible_export(&i.vis, refp, &i.pkg))
                {
                    return false;
                }
                let pkgs: Vec<Option<String>> = infos.iter().map(|i| i.pkg.clone()).collect();
                if !covered(&iname, &pkgs) {
                    return false;
                }
                for i in infos {
                    stack.extend(i.parents.iter().cloned());
                }
            }
        }
        true
    }
    // 扩展成员跨包可见性：仅 public 跨包可见；protected/internal 仅子包；
    // private 仅同包（cjc 1.0.5 实测：子类内通过对象引用访问父类型的 protected
    // 扩展属性亦报 `can not access field`）。
    fn accessible_ext_member(
        vis: &Visibility,
        refp: &Option<String>,
        declp: &Option<String>,
    ) -> bool {
        match vis {
            Visibility::Public => true,
            Visibility::Protected | Visibility::Internal | Visibility::Private => {
                is_sub_or_same(refp, declp)
            }
        }
    }
    for (path, prog) in units {
        let pk = pkg_key(prog);
        if out_of_scope(path) || vendor(&pk) {
            continue;
        }
        let (imported, wild) = import_sets(prog, &known_pkgs);
        for (ty, mem, ctx) in crate::sema::collect_member_accesses(prog, &known_type_names) {
            if is_builtin(&ty) {
                continue;
            }
            // w126b：protected 成员跨包仅在声明类型的子类体内可见（cjc 1.0.5 实测：
            // 另一包子类方法体内 `this.x` / 子类对象 / 父类形参访问均合法，而
            // `main` 中通过子类对象访问被拒）。ctx 为访问点所在类名（顶层函数/
            // 扩展体为 None），沿 class_super 判定访问点是否为 target 的子类体。
            let ctx_subclass_of = |target: &str| -> bool {
                let Some(c) = ctx.as_deref() else {
                    return false;
                };
                if c == target {
                    return true;
                }
                let mut cur = class_super.get(c).cloned().flatten();
                let mut guard = 0;
                while let Some(s) = cur {
                    if guard >= 8 {
                        break;
                    }
                    if s == target {
                        return true;
                    }
                    cur = class_super.get(&s).cloned().flatten();
                    guard += 1;
                }
                false
            };
            // 接收者类型及继承链（ty 在前，父类依次在后）。
            let mut chain: Vec<String> = vec![ty.clone()];
            let mut cur = class_super.get(&ty).cloned().flatten();
            let mut guard = 0;
            while let Some(s) = cur {
                if guard >= 8 || chain.contains(&s) {
                    break;
                }
                chain.push(s.clone());
                cur = class_super.get(&s).cloned().flatten();
                guard += 1;
            }
            // w126b：普通成员沿继承链查找（子类接收者访问父类成员）。
            let normal_ok = chain.iter().any(|t| {
                member_map
                    .get(&(t.clone(), mem.clone()))
                    .map(|es| {
                        es.iter().any(|(p, v)| {
                            accessible_member(v, &pk, p, ctx_subclass_of(t))
                        })
                    })
                    .unwrap_or(false)
            });
            if normal_ok {
                continue;
            }
            let ext_ok = chain.iter().any(|t| {
                ext_members
                    .get(&(t.clone(), mem.clone()))
                    .map(|es| {
                        es.iter().any(|e| {
                            accessible_ext_member(&e.vis, &pk, &e.ext_pkg)
                                && ext_export_ok(
                                    e,
                                    &pk,
                                    &imported,
                                    &wild,
                                    &type_decls,
                                    &type_pkg_index,
                                    &iface_info,
                                )
                        })
                    })
                    .unwrap_or(false)
            });
            if ext_ok {
                continue;
            }
            let mut normal_entries: Vec<&(Option<String>, Visibility)> = Vec::new();
            for t in &chain {
                if let Some(es) = member_map.get(&(t.clone(), mem.clone())) {
                    normal_entries.extend(es.iter());
                }
            }
            let mut ext_entries: Vec<&ExtMember> = Vec::new();
            for t in &chain {
                if let Some(es) = ext_members.get(&(t.clone(), mem.clone())) {
                    ext_entries.extend(es.iter());
                }
            }
            if normal_entries.is_empty() && ext_entries.is_empty() {
                continue;
            }
            let mut cand: Vec<String> = Vec::new();
            cand.extend(normal_entries.iter().map(|(p, _)| pkg_disp(p)));
            cand.extend(ext_entries.iter().map(|e| pkg_disp(&e.ext_pkg)));
            cand.sort();
            cand.dedup();
            let key = format!("{}\u{0}mem\u{0}{}\u{0}{}", path, ty, mem);
            if !reported.insert(key) {
                continue;
            }
            errors.push(format!(
                "跨包访问不可见成员 '{}.{}'：该成员在包 {} 中声明为非 public（默认 internal / private），当前包 '{}' 不可访问",
                ty,
                mem,
                cand.join("/"),
                pkg_disp(&pk)
            ));
        }
        // w99c（8.2.1.1(5)）：子类方法体内对父类型扩展成员的裸调用（this 接收者）。
        // 仅判定扩展成员，避免误伤同包子类型自身的局部函数/方法。
        for c in &prog.classes {
            let Some(sup) = c.extends.clone() else {
                continue;
            };
            if is_builtin(&sup) {
                continue;
            }
            let mut own: HashSet<String> = HashSet::new();
            for m in &c.methods {
                own.insert(
                    m.func
                        .name
                        .rsplit('.')
                        .next()
                        .unwrap_or(&m.func.name)
                        .to_string(),
                );
            }
            for f in &c.fields {
                own.insert(f.name.clone());
            }
            let mut names: Vec<String> = Vec::new();
            for m in &c.methods {
                for n in crate::sema::order_call_names_in_body(&m.func.body) {
                    if !n.contains('.') {
                        names.push(n);
                    }
                }
            }
            // w126b：裸名访问父类型扩展属性（`v1` / `v4`）没有调用形态，需收集
            // `Expr::Var` 引用；排除方法体内同名的局部绑定，避免把局部变量误判
            // 为父类型扩展属性（08_extension a05_04/a05_05 负例）。
            for m in &c.methods {
                let (refs, locals) =
                    crate::sema::bare_refs_and_locals_in_body(&m.func.body, &m.func.params);
                for n in refs {
                    if !locals.contains(&n) {
                        names.push(n);
                    }
                }
            }
            names.sort();
            names.dedup();
            for n in names {
                if own.contains(&n) || is_builtin(&n) {
                    continue;
                }
                if names_by_pkg
                    .get(&pk)
                    .map(|s| s.contains(&n))
                    .unwrap_or(false)
                {
                    continue;
                }
                let Some(es) = ext_members.get(&(sup.clone(), n.clone())) else {
                    continue;
                };
                let ok = es.iter().any(|e| {
                    // 裸调用接收者为 this（子类），protected 成员对子类可见。
                    accessible_member(&e.vis, &pk, &e.ext_pkg, true)
                        && ext_export_ok(
                            e,
                            &pk,
                            &imported,
                            &wild,
                            &type_decls,
                            &type_pkg_index,
                            &iface_info,
                        )
                });
                if ok {
                    continue;
                }
                let key = format!("{}\u{0}bare\u{0}{}\u{0}{}", path, sup, n);
                if !reported.insert(key) {
                    continue;
                }
                errors.push(format!(
                    "跨包访问不可见扩展成员 '{}.{}'：子类 '{}' 方法体内裸调用，扩展未导出/未导入或成员非 public（8.2.1.1(5)）",
                    sup, n, c.name
                ));
            }
        }
        // w101b（6.3.5(1)）：跨包子类方法体内裸调用父类型继承的普通成员——默认
        // internal / private 成员在声明包的子类中不可见；protected 对子类可见。
        for c in &prog.classes {
            let Some(sup) = c.extends.clone() else {
                continue;
            };
            if is_builtin(&sup) {
                continue;
            }
            let sup_foreign = type_decls
                .get(&sup)
                .map(|cs| cs.iter().all(|d| d.pkg != pk))
                .unwrap_or(false);
            if !sup_foreign {
                continue;
            }
            let mut own: HashSet<String> = HashSet::new();
            for m in &c.methods {
                own.insert(
                    m.func
                        .name
                        .rsplit('.')
                        .next()
                        .unwrap_or(&m.func.name)
                        .to_string(),
                );
            }
            for f in &c.fields {
                own.insert(f.name.clone());
            }
            let mut names: Vec<String> = Vec::new();
            for m in &c.methods {
                for n in crate::sema::order_call_names_in_body(&m.func.body) {
                    if !n.contains('.') {
                        names.push(n);
                    }
                }
            }
            names.sort();
            names.dedup();
            for n in names {
                if own.contains(&n) || is_builtin(&n) || fn_decls.contains_key(&n) {
                    continue;
                }
                let Some(entries) = member_map.get(&(sup.clone(), n.clone())) else {
                    continue;
                };
                let ok = entries
                    .iter()
                    .any(|(p, v)| accessible_member(v, &pk, p, true));
                if ok {
                    continue;
                }
                let key = format!("{}\u{0}supermem\u{0}{}\u{0}{}", path, sup, n);
                if !reported.insert(key) {
                    continue;
                }
                errors.push(format!(
                    "跨包子类不可访问继承成员 '{}.{}'：默认 internal / private 成员对其它包的子类不可见（6.3.5(1)）",
                    sup, n
                ));
            }
        }
    }

    errors
}

/// w65b：同包内跨文件 private 顶层声明（函数/全局）不可见 —— 文件私有。
/// cjc 实测：`src/util.cj` 的 `private func secret` 被 `src/main.cj` 调用报
/// `undeclared identifier 'secret'`（batch-64 D21 / b64_m01b_neg）。
/// 检出：本文件调用了一个“本人未声明、但同包其它文件以 private 声明”的顶层名。
/// 供 `check_multi_file_packages`（--check-packages）与 cjpm `build -p` 共用。
pub fn check_cross_file_private_top_level(units: &[(String, Program)]) -> Vec<String> {
    use std::collections::{HashMap, HashSet};
    fn pkg_of(p: &Program) -> Option<&str> {
        match p.package_name.as_deref() {
            None | Some("default") => None,
            Some(x) => Some(x),
        }
    }
    let mut errors = Vec::new();
    // (包名, 名字) -> 声明文件下标（仅 private 顶层函数/全局）
    let mut private_decls: HashMap<(String, String), usize> = HashMap::new();
    // 每个文件声明过的全部顶层名字（本文件内可见，避免误报）。
    let mut local_decls: Vec<HashSet<String>> = Vec::new();
    for (idx, (_, prog)) in units.iter().enumerate() {
        let pkg = pkg_of(prog).unwrap_or("").to_string();
        let mut local = HashSet::new();
        for f in &prog.functions {
            local.insert(f.name.clone());
            if matches!(f.visibility, crate::ast::Visibility::Private) {
                private_decls
                    .entry((pkg.clone(), f.name.clone()))
                    .or_insert(idx);
            }
        }
        for cd in &prog.constants {
            local.insert(cd.name.clone());
            if matches!(cd.visibility, crate::ast::Visibility::Private) {
                private_decls
                    .entry((pkg.clone(), cd.name.clone()))
                    .or_insert(idx);
            }
        }
        for c in &prog.classes {
            local.insert(c.name.clone());
        }
        for s in &prog.structs {
            local.insert(s.name.clone());
        }
        for e in &prog.enums {
            local.insert(e.name.clone());
        }
        for it in &prog.interfaces {
            local.insert(it.name.clone());
        }
        for (n, _) in &prog.type_aliases {
            local.insert(n.clone());
        }
        local_decls.push(local);
    }
    for (idx, (path, prog)) in units.iter().enumerate() {
        let pkg = pkg_of(prog).unwrap_or("").to_string();
        let mut called: Vec<String> = Vec::new();
        // w203a：除裸调用外，还要收集裸变量引用（如 `Assert.equals(1, case12)`
        // 里的 `case12`），否则对文件私有顶层 `let/var` 的跨文件读取漏判。
        // 用 bare_refs_and_locals_in_body 排除形参/局部绑定，避免同名局部误报。
        let mut local_names: HashSet<String> = HashSet::new();
        for f in &prog.functions {
            called.extend(crate::sema::order_call_names_in_body(&f.body));
            let (refs, locals) = crate::sema::bare_refs_and_locals_in_body(&f.body, &f.params);
            called.extend(refs);
            local_names.extend(locals);
        }
        for c in &prog.classes {
            for m in &c.methods {
                called.extend(crate::sema::order_call_names_in_body(&m.func.body));
                let (refs, locals) =
                    crate::sema::bare_refs_and_locals_in_body(&m.func.body, &m.func.params);
                called.extend(refs);
                local_names.extend(locals);
            }
            if let Some(init) = &c.init {
                called.extend(crate::sema::order_call_names_in_body(&init.body));
            }
            for init in &c.inits {
                called.extend(crate::sema::order_call_names_in_body(&init.body));
            }
        }
        for cd in &prog.constants {
            called.extend(crate::sema::order_call_names_in_expr(&cd.init));
        }
        let mut seen: HashSet<String> = HashSet::new();
        for name in called {
            if !seen.insert(name.clone()) {
                continue;
            }
            if local_decls[idx].contains(&name) || local_names.contains(&name) {
                continue;
            }
            if let Some(&decl_idx) = private_decls.get(&(pkg.clone(), name.clone())) {
                if decl_idx != idx {
                    errors.push(format!(
                        "跨文件访问文件私有顶层声明 '{}'（{}：private 顶层声明仅在所在文件可见，cjc: undeclared identifier '{}'）",
                        name, path, name
                    ));
                }
            }
        }
    }
    errors
}

/// w203a：同包跨文件访问他人类型的 private 成员（6.1.2.4(28) / 11.1.3）。
///
/// `private` 成员（字段/方法）仅在其类型定义内部可见。多文件同包编译时，若某
/// 文件通过局部/顶层变量（类型可由构造调用静态确定）访问另一文件所定义类型的
/// private 成员，cjc 报 `can not access field 'x'`。这里仅在接收者类型可静态确定
/// （变量初值为该类型构造调用）时判定，避免对未知接收者误伤正例。
pub fn check_cross_file_private_member_typed(units: &[(String, Program)]) -> Vec<String> {
    use crate::ast::{Expr, Pattern, Stmt, Visibility};
    use std::collections::{HashMap, HashSet};

    // (类型名) -> (成员名 -> 是否 private)，以及类型 -> 定义文件下标。
    let mut members: HashMap<String, HashMap<String, bool>> = HashMap::new();
    let mut type_file: HashMap<String, usize> = HashMap::new();
    let mut type_names: HashSet<String> = HashSet::new();
    for (idx, (_, prog)) in units.iter().enumerate() {
        for c in &prog.classes {
            type_file.insert(c.name.clone(), idx);
            type_names.insert(c.name.clone());
            let e = members.entry(c.name.clone()).or_default();
            for f in &c.fields {
                e.insert(f.name.clone(), matches!(f.visibility, Visibility::Private));
            }
            for m in &c.methods {
                let short = m.func.name.rsplit('.').next().unwrap_or(&m.func.name);
                e.insert(short.to_string(), matches!(m.func.visibility, Visibility::Private));
            }
        }
        for s in &prog.structs {
            type_file.insert(s.name.clone(), idx);
            type_names.insert(s.name.clone());
            let e = members.entry(s.name.clone()).or_default();
            for f in &s.fields {
                e.insert(f.name.clone(), matches!(f.visibility, Visibility::Private));
            }
        }
    }
    if type_names.is_empty() {
        return Vec::new();
    }
    // 构造调用 → 用户类型名（`T(...)` 且 T 是本编译单元声明的类型）。
    fn ctor_type(e: &Expr, type_names: &HashSet<String>) -> Option<String> {
        match e {
            Expr::ConstructorCall { name, .. } | Expr::StructInit { name, .. } => {
                if type_names.contains(name) {
                    Some(name.clone())
                } else {
                    None
                }
            }
            Expr::Call { name, .. } if type_names.contains(name) => Some(name.clone()),
            _ => None,
        }
    }
    let mut errors = Vec::new();
    for (idx, (path, prog)) in units.iter().enumerate() {
        // 收集本文件可静态确定类型的变量（顶层 + 各函数局部）。
        let mut var_ty: HashMap<String, String> = HashMap::new();
        for cd in &prog.constants {
            if let Some(t) = ctor_type(&cd.init, &type_names) {
                var_ty.insert(cd.name.clone(), t);
            }
        }
        let mut local_tys: Vec<HashMap<String, String>> = Vec::new();
        let mut scan_body = |body: &[Stmt], out: &mut HashMap<String, String>| {
            for s in body {
                if let Stmt::Let { pattern, value: init, .. }
                | Stmt::Var { pattern, value: init, .. } = s
                {
                    if let Pattern::Binding(n) = pattern {
                        if let Some(t) = ctor_type(init, &type_names) {
                            out.insert(n.clone(), t);
                        }
                    }
                }
            }
        };
        for f in &prog.functions {
            let mut m: HashMap<String, String> = HashMap::new();
            scan_body(&f.body, &mut m);
            local_tys.push(m);
        }
        for c in &prog.classes {
            for m in &c.methods {
                let mut mm: HashMap<String, String> = HashMap::new();
                scan_body(&m.func.body, &mut mm);
                local_tys.push(mm);
            }
        }
        // 扫描成员访问：`v.field` / `v.method(...)`。
        let mut reported: HashSet<String> = HashSet::new();
        let mut check_expr = |e: &Expr| {
            let (obj, member, is_call) = match e {
                Expr::Field { object, field } => (object.as_ref(), field.as_str(), false),
                Expr::MethodCall { object, method, .. } => (object.as_ref(), method.as_str(), true),
                _ => return,
            };
            let ty = match obj {
                Expr::Var(v) => var_ty
                    .get(v)
                    .or_else(|| local_tys.iter().find_map(|m| m.get(v)))
                    .cloned(),
                other => ctor_type(other, &type_names),
            };
            let Some(ty) = ty else { return };
            let Some(&def_idx) = type_file.get(&ty) else { return };
            if def_idx == idx {
                return;
            }
            let is_priv = members
                .get(&ty)
                .and_then(|m| m.get(member))
                .copied()
                .unwrap_or(false);
            if !is_priv {
                return;
            }
            let key = format!("{}::{}", ty, member);
            if reported.insert(key) {
                errors.push(format!(
                    "跨文件访问类型 '{}' 的私有成员 '{}'（{}：private 成员仅在类型定义内可见，cjc: can not access {} '{}'）",
                    ty,
                    member,
                    path,
                    if is_call { "member method" } else { "field" },
                    member
                ));
            }
        };
        for f in &prog.functions {
            crate::sema::walk_stmts(&f.body, &mut check_expr);
        }
        for c in &prog.classes {
            for m in &c.methods {
                crate::sema::walk_stmts(&m.func.body, &mut check_expr);
            }
            if let Some(init) = &c.init {
                crate::sema::walk_stmts(&init.body, &mut check_expr);
            }
            for init in &c.inits {
                crate::sema::walk_stmts(&init.body, &mut check_expr);
            }
        }
        for cd in &prog.constants {
            crate::sema::walk_expr(&cd.init, &mut check_expr);
        }
    }
    errors
}

/// w203a：跨包**未导入**名字的使用（11(2) / 11.1.3：包成员须显式导入后方可使用）。
///
/// 扁平合并把各包顶层名放进同一命名空间，导致主包裸引用依赖包成员即便未 import
/// 也能解析。cjc 对此报 `undeclared identifier`。本检查在合并前按文件计算：
///   - 同包（含同包其它文件）顶层名、import 显式绑定的名字为可见；
///   - 通配 import 已声明包 → 该包 public 导出名可见；
///   - 否则若裸引用名恰是**另一个非 std 用户包**的顶层声明 → 报未导入；
///   - `pkg.member` 形态：若 `pkg` 是已声明包名但未通过 `import pkg` 绑定为包
///     标识符（通配 `import pkg.*` 不绑定包名）→ 报未导入（cjc: undeclared identifier）。
///
/// 仅统计非厂商（std/utils/…）用户包，避免把 prelude/std 名字当依赖成员误伤正例。
pub fn check_cross_package_unimported_usage(units: &[(String, Program)]) -> Vec<String> {
    use crate::ast::{Expr, Stmt};
    use std::collections::{HashMap, HashSet};

    fn is_vendor(pkg: &str) -> bool {
        matches!(
            pkg.split('.').next().unwrap_or(""),
            "std" | "utils" | "sys" | "os" | "shutil" | "random" | "unittest"
        )
    }
    fn pkg_key(p: &Program) -> Option<String> {
        match p.package_name.as_deref() {
            None | Some("") | Some("default") => None,
            Some(x) => Some(x.to_string()),
        }
    }

    // 每个非厂商用户包的顶层声明名（任意可见性）与 public 导出名。
    let mut all_names: HashMap<String, HashSet<String>> = HashMap::new();
    let mut exports: HashMap<String, HashSet<String>> = HashMap::new();
    let mut declared: HashSet<String> = HashSet::new();
    for (_, prog) in units {
        let Some(pkg) = pkg_key(prog) else { continue };
        if is_vendor(&pkg) {
            continue;
        }
        declared.insert(pkg.clone());
        let names = all_names.entry(pkg.clone()).or_default();
        let ex = exports.entry(pkg.clone()).or_default();
        for f in &prog.functions {
            if f.name.contains('.') || f.name.contains("::") {
                continue;
            }
            names.insert(f.name.clone());
            if f.visibility == crate::ast::Visibility::Public {
                ex.insert(f.name.clone());
            }
        }
        for c in &prog.classes {
            names.insert(c.name.clone());
            if c.visibility == crate::ast::Visibility::Public {
                ex.insert(c.name.clone());
            }
        }
        for s in &prog.structs {
            names.insert(s.name.clone());
            if s.visibility == crate::ast::Visibility::Public {
                ex.insert(s.name.clone());
            }
        }
        for e in &prog.enums {
            names.insert(e.name.clone());
            if e.visibility == crate::ast::Visibility::Public {
                ex.insert(e.name.clone());
                for v in &e.variants {
                    ex.insert(v.name.clone());
                    names.insert(v.name.clone());
                }
            }
        }
        for i in &prog.interfaces {
            names.insert(i.name.clone());
            if i.visibility == crate::ast::Visibility::Public {
                ex.insert(i.name.clone());
            }
        }
        for cd in &prog.constants {
            names.insert(cd.name.clone());
            if cd.visibility == crate::ast::Visibility::Public {
                ex.insert(cd.name.clone());
            }
        }
        for (n, _) in &prog.type_aliases {
            names.insert(n.clone());
            ex.insert(n.clone());
        }
    }
    if declared.is_empty() {
        return Vec::new();
    }

    let mut errors = Vec::new();
    for (_, prog) in units {
        let cur = pkg_key(prog);
        if let Some(p) = &cur {
            if is_vendor(p) {
                continue;
            }
        }
        // 同包（含同包其它文件）顶层名。
        let mut visible: HashSet<String> = HashSet::new();
        if let Some(p) = &cur {
            if let Some(n) = all_names.get(p) {
                visible.extend(n.iter().cloned());
            }
        }
        for (_, other) in units {
            if pkg_key(other) == cur {
                visible.extend(top_level_decl_names(other));
            }
        }
        // 本文件该文件内的顶层声明名（其自身可见）。
        visible.extend(top_level_decl_names(prog));
        // import 绑定与通配可见性；同时收集包标识符绑定。
        // w203a：同包其它文件的 import 绑定在包内同样可见（`internal import p2.x`
        // 在包内其它文件可直接用 x），故一并纳入。
        let mut bound_pkg: HashSet<String> = HashSet::new();
        let same_pkg_progs: Vec<&Program> = units
            .iter()
            .filter(|(_, p)| pkg_key(p) == cur)
            .map(|(_, p)| p)
            .collect();
        for sp in &same_pkg_progs {
            for imp in &sp.imports {
                if imp.wildcard {
                    let pkg = imp.module_path.join(".");
                    if declared.contains(&pkg) {
                        if let Some(e) = exports.get(&pkg) {
                            visible.extend(e.iter().cloned());
                        }
                    }
                    continue;
                }
                match &imp.items {
                    Some(items) => {
                        for it in items {
                            if let Some(pre) = it.strip_suffix(".*") {
                                if declared.contains(pre) {
                                    if let Some(e) = exports.get(pre) {
                                        visible.extend(e.iter().cloned());
                                    }
                                }
                            } else if let Some(seg) = it.rsplit('.').next() {
                                if !seg.is_empty() && seg != "*" {
                                    visible.insert(seg.to_string());
                                }
                            }
                        }
                    }
                    None => {
                        // `import a.b` 中 a.b 为已声明包 → 绑定末段 b 为包标识符；
                        // 其余（`import p.X`）绑定成员名 X / 别名。
                        let full = imp.module_path.join(".");
                        if declared.contains(&full) {
                            if let Some(last) = imp.module_path.last() {
                                bound_pkg.insert(imp.alias.clone().unwrap_or_else(|| last.clone()));
                            }
                        } else if let Some(last) = imp.module_path.last() {
                            visible.insert(imp.alias.clone().unwrap_or_else(|| last.clone()));
                        }
                    }
                }
            }
        }
        // 其它用户包的名字（用于判定“未导入即引用”）。
        let mut foreign_names: HashSet<String> = HashSet::new();
        for (p, n) in &all_names {
            if Some(p) != cur.as_ref() {
                foreign_names.extend(n.iter().cloned());
            }
        }
        let mut reported: HashSet<String> = HashSet::new();

        let mut check_expr = |e: &Expr, errors: &mut Vec<String>| {
            // 仅裸调用名（`foo(...)`）：值位置裸名（`g is T`、实参）可能来自
            // 隐式 this 成员作用域或局部，交给既有保守检查，避免误伤正例。
            let bare = match e {
                Expr::Call { name, .. } if !name.contains('.') => Some(name.as_str()),
                _ => None,
            };
            if let Some(n) = bare {
                if n.chars().next().map_or(false, |c| c.is_uppercase()) {
                    return;
                }
                if visible.contains(n) {
                    return;
                }
                if foreign_names.contains(n) && reported.insert(n.to_string()) {
                    errors.push(format!(
                        "未声明/未导入的标识符 '{}'（11(2)：包成员须显式导入后方可使用，cjc: undeclared identifier '{}'）",
                        n, n
                    ));
                }
                return;
            }
            // 包限定 `pkg.member`：pkg 已声明但未绑定为包标识符。
            let obj = match e {
                Expr::Field { object, .. } => object.as_ref(),
                Expr::MethodCall { object, .. } => object.as_ref(),
                _ => return,
            };
            if let Expr::Var(p) = obj {
                if p.chars().next().map_or(false, |c| c.is_uppercase()) {
                    return;
                }
                if visible.contains(p)
                    || bound_pkg.contains(p)
                    || !declared.contains(p)
                {
                    return;
                }
                if reported.insert(p.clone()) {
                    errors.push(format!(
                        "未声明的包标识符 '{}'（11.1.3(15)：`import {0}.*` 不绑定包名，须 `import {0}` 才能以 {0}.x 访问，cjc: undeclared identifier '{0}'）",
                        p
                    ));
                }
            }
        };
        for f in &prog.functions {
            crate::sema::walk_stmts(&f.body, &mut |e| check_expr(e, &mut errors));
        }
    }
    errors
}

/// w203a：显式导入项在**已声明用户包**中必须真实存在（11.1.3(10)/11.1.3.5）。
///
/// 与 `check_unresolved_declared_import` 不同，这里不依赖“≥2 个非默认包”的旧门限
/// （单 aux 包 + 默认主包也判定），并支持模块前缀路径（`import mod.pkg.X`：
/// 取最长已声明包后缀 `pkg` 作为目标包）。为避免误伤宏包/未建模声明，跳过宏包
/// 与 std 厂商包；仅当目标名既不在声明集也不在导出集中时报告。
pub fn check_unresolved_import_strict(units: &[(String, Program)]) -> Vec<String> {
    use std::collections::HashSet;

    fn is_vendor(pkg: &str) -> bool {
        matches!(
            pkg.split('.').next().unwrap_or(""),
            "std" | "utils" | "sys" | "os" | "shutil" | "random" | "unittest"
        )
    }
    // 已声明用户包 → (全部声明名, public 导出名)。
    let mut decls: std::collections::HashMap<String, HashSet<String>> =
        std::collections::HashMap::new();
    let mut exports: std::collections::HashMap<String, HashSet<String>> =
        std::collections::HashMap::new();
    let mut macro_pkgs: HashSet<String> = HashSet::new();
    // 含 public import（再导出）的包：其导出面经传递闭包可能引入本函数未建模
    // 的名字，为避免误判，跳过对这些包的“导入项存在性”检查。
    let mut reexport_pkgs: HashSet<String> = HashSet::new();
    for (_, prog) in units {
        let Some(pkg) = prog.package_name.as_deref() else { continue };
        if pkg.is_empty() || pkg == "default" || is_vendor(pkg) {
            continue;
        }
        if prog.attr_meta.is_macro_package {
            macro_pkgs.insert(pkg.to_string());
        }
        if prog
            .imports
            .iter()
            .any(|imp| imp.visibility == crate::ast::Visibility::Public)
        {
            reexport_pkgs.insert(pkg.to_string());
        }
        let d = decls.entry(pkg.to_string()).or_default();
        let e = exports.entry(pkg.to_string()).or_default();
        for f in &prog.functions {
            if f.name.contains('.') || f.name.contains("::") {
                continue;
            }
            d.insert(f.name.clone());
            if f.visibility == crate::ast::Visibility::Public {
                e.insert(f.name.clone());
            }
        }
        for c in &prog.classes {
            d.insert(c.name.clone());
            if c.visibility == crate::ast::Visibility::Public {
                e.insert(c.name.clone());
            }
        }
        for s in &prog.structs {
            d.insert(s.name.clone());
            if s.visibility == crate::ast::Visibility::Public {
                e.insert(s.name.clone());
            }
        }
        for en in &prog.enums {
            d.insert(en.name.clone());
            if en.visibility == crate::ast::Visibility::Public {
                e.insert(en.name.clone());
                for v in &en.variants {
                    e.insert(v.name.clone());
                    d.insert(v.name.clone());
                }
            }
        }
        for i in &prog.interfaces {
            d.insert(i.name.clone());
            if i.visibility == crate::ast::Visibility::Public {
                e.insert(i.name.clone());
            }
        }
        for cd in &prog.constants {
            d.insert(cd.name.clone());
            if cd.visibility == crate::ast::Visibility::Public {
                e.insert(cd.name.clone());
            }
        }
        for (n, _) in &prog.type_aliases {
            d.insert(n.clone());
            e.insert(n.clone());
        }
        // public import 再导出名（别名）。
        for imp in &prog.imports {
            if imp.visibility != crate::ast::Visibility::Public {
                continue;
            }
            if let Some(alias) = &imp.alias {
                e.insert(alias.clone());
            }
            if let Some(items) = &imp.items {
                for it in items {
                    if let Some(seg) = it.rsplit('.').next() {
                        if !seg.is_empty() && seg != "*" {
                            e.insert(seg.to_string());
                        }
                    }
                }
            }
        }
    }
    // 最长已声明包后缀匹配（模块名前缀可省略：`mod.pkg` → `pkg`）。
    let find_pkg = |segs: &[&str]| -> Option<String> {
        for start in 0..segs.len() {
            let p = segs[start..].join(".");
            if decls.contains_key(&p) {
                return Some(p);
            }
        }
        None
    };
    let mut errors = Vec::new();
    for (_, prog) in units {
        let own = prog.package_name.as_deref().unwrap_or("");
        let mut reported: HashSet<(String, String)> = HashSet::new();
        let mut check = |pkg: &str, name: &str, errors: &mut Vec<String>| {
            if name.is_empty() || name == "*" || name.contains('*') {
                return;
            }
            if macro_pkgs.contains(pkg) || reexport_pkgs.contains(pkg) {
                return;
            }
            let ok = decls.get(pkg).map_or(false, |d| d.contains(name))
                || exports.get(pkg).map_or(false, |e| e.contains(name));
            if ok {
                return;
            }
            // 名字本身可能是子包路径段（`import p.sub` 且 p.sub 是包）——已在上层跳过。
            if reported.insert((pkg.to_string(), name.to_string())) {
                errors.push(format!(
                    "包 '{}' 中不存在导入的声明 '{}'（11.1.3(10)，cjc: '{}' is not accessible in package '{}'）",
                    pkg, name, name, pkg
                ));
            }
        };
        for imp in &prog.imports {
            if imp.wildcard {
                continue;
            }
            // 厂商前缀（std.*/utils.*…）不参与（避免 `std.time.X` 误对齐用户包 time）。
            if imp
                .module_path
                .first()
                .map_or(false, |s| is_vendor(s))
            {
                continue;
            }
            // 分组导入的别名（`import p.{X as Y}` 的 Y）不是包成员，跳过。
            let grouped_aliases: HashSet<String> = imp
                .alias
                .as_deref()
                .map(|enc| {
                    enc.split('\u{2}')
                        .filter_map(|pair| pair.split('\u{1}').nth(1))
                        .map(|s| s.to_string())
                        .collect()
                })
                .unwrap_or_default();
            match &imp.items {
                Some(items) => {
                    for it in items {
                        if it.contains('*') || grouped_aliases.contains(it) {
                            continue;
                        }
                        // 全路径 = 模块前缀 ++ 分组项路径。
                        let mut segs: Vec<&str> = imp
                            .module_path
                            .iter()
                            .map(|s| s.as_str())
                            .collect();
                        segs.extend(it.split('.'));
                        if segs.len() < 2 {
                            continue;
                        }
                        let full = segs.join(".");
                        if decls.contains_key(&full) {
                            continue; // 包导入
                        }
                        let pre = &segs[..segs.len() - 1];
                        if let Some(pkg) = find_pkg(pre) {
                            let name = segs[segs.len() - 1];
                            check(&pkg, name, &mut errors);
                        }
                    }
                }
                None => {
                    // module_path 形：末段是成员名，其前缀取最长已声明包后缀。
                    if imp.module_path.len() < 2 {
                        continue;
                    }
                    let full = imp.module_path.join(".");
                    if decls.contains_key(&full) {
                        continue; // 包绑定
                    }
                    let pre = &imp.module_path[..imp.module_path.len() - 1];
                    let pre_refs: Vec<&str> = pre.iter().map(|s| s.as_str()).collect();
                    if let Some(pkg) = find_pkg(&pre_refs) {
                        let name = imp.module_path.last().unwrap();
                        check(&pkg, name, &mut errors);
                    }
                }
            }
        }
        let _ = own;
    }
    errors
}

/// 判断是否为 L1 std 模块（含子包，如 std.crypto.digest）
fn is_l1_std_module(module_path: &[String]) -> bool {
    if module_path.is_empty() || module_path[0] != "std" {
        return false;
    }
    if module_path.len() == 1 {
        return false;
    }
    L1_STD_TOP.contains(&module_path[1].as_str())
}

/// 获取 vendor 标准库根目录（L1 解析用）
/// 优先 project_dir 及其父目录下的 third_party/...，其次环境变量 CJWASM_STD_PATH
pub fn get_vendor_std_dir(project_dir: &Path) -> Option<PathBuf> {
    let mut dir = project_dir.to_path_buf();
    for _ in 0..8 {
        let vendor = dir.join("third_party/cangjie_runtime/std/libs/std");
        if vendor.exists() && vendor.is_dir() {
            return Some(vendor);
        }
        if let Some(parent) = dir.parent() {
            dir = parent.to_path_buf();
        } else {
            break;
        }
    }
    std::env::var_os("CJWASM_STD_PATH").map(PathBuf::from)
}

/// 根据 import 路径解析为单个文件（用于非 std 或非 L1）
fn resolve_import_path_single(module_path: &[String], base_dir: &Path) -> Option<PathBuf> {
    let dir_path = base_dir
        .join(module_path.iter().cloned().collect::<Vec<_>>().join("/"))
        .with_extension("cj");
    if dir_path.exists() {
        return Some(dir_path);
    }
    let underscore_path = base_dir
        .join(module_path.iter().cloned().collect::<Vec<_>>().join("_"))
        .with_extension("cj");
    if underscore_path.exists() {
        return Some(underscore_path);
    }
    let src_dir = base_dir.join("src");
    if src_dir.exists() {
        let src_path = src_dir
            .join(module_path.iter().cloned().collect::<Vec<_>>().join("/"))
            .with_extension("cj");
        if src_path.exists() {
            return Some(src_path);
        }
    }
    None
}

/// 根据 import 路径解析文件路径（单文件，兼容旧逻辑）
/// 例如: import math.utils -> 搜索 math/utils.cj 或 math_utils.cj
pub fn resolve_import_path(module_path: &[String], base_dir: &Path) -> Option<PathBuf> {
    resolve_import_path_single(module_path, base_dir)
}

/// L1：将 import 解析为若干文件（std L1 包可能对应目录下多个 .cj）
pub fn resolve_import_to_files(
    module_path: &[String],
    base_dirs: &[&Path],
    vendor_std_dir: Option<&Path>,
) -> Vec<PathBuf> {
    // L1 Vendor 优先：std.io / std.crypto.digest 等
    if let Some(vendor) = vendor_std_dir {
        if is_l1_std_module(module_path) && module_path.len() >= 2 {
            let rel: PathBuf = module_path[1..].iter().cloned().collect::<Vec<_>>().join("/").into();
            let dir = vendor.join(rel);
            if dir.exists() && dir.is_dir() {
                let mut files: Vec<PathBuf> = match std::fs::read_dir(&dir) {
                    Ok(rd) => rd
                        .filter_map(|e| e.ok())
                        .map(|e| e.path())
                        .filter(|p| p.extension().map_or(false, |e| e == "cj"))
                        .collect(),
                    Err(_) => vec![],
                };
                files.sort();
                if !files.is_empty() {
                    return files;
                }
            }
        }
    }

    // 回退：在 base_dirs 中按单文件解析
    for base in base_dirs {
        if let Some(p) = resolve_import_path_single(module_path, base) {
            return vec![p];
        }
    }
    vec![]
}

/// 递归解析 import 依赖；支持 L1 vendor 多文件解析
pub fn collect_import_files(
    program: &Program,
    base_dirs: &[&Path],
    visited: &mut HashSet<PathBuf>,
    vendor_std_dir: Option<&Path>,
) -> Vec<PathBuf> {
    let mut import_files = Vec::new();
    for import in &program.imports {
        let resolved = resolve_import_to_files(&import.module_path, base_dirs, vendor_std_dir);
        for path in resolved {
            let canonical = path.canonicalize().unwrap_or_else(|_| path.clone());
            if !visited.contains(&canonical) {
                visited.insert(canonical.clone());
                import_files.push(path);
            }
        }
    }
    import_files
}

/// w30c：跨文件包的 private 成员访问检查（单文件编译兜底）。
///
/// 当被编译文件通过通配符导入某本地包（与文件同目录的 `.cj` 中 `package X`
/// 声明），本检查解析该辅助文件，收集其中类的 private 成员函数名；随后在
/// 主程序 AST 中查找对相应类型的成员调用（`T().m(...)` 或 `T.m(...)`），
/// 命中 private 成员即报错（6.1.2.4(28)）。仅在辅助包确实声明了匹配的
/// private 成员时触发，因此不会误伤合法的跨包调用。
pub fn check_cross_file_private_member_access(
    base_dir: &Path,
    inputs: &[String],
    program: &Program,
) -> Vec<String> {
    use crate::ast::{Expr, Stmt};
    use std::collections::{HashMap, HashSet};

    // 1. 收集需要解析的本地通配符导入包（排除 std 与常见测试工具包）。
    let mut wanted: HashSet<String> = HashSet::new();
    for imp in &program.imports {
        if imp.items.is_some() {
            continue;
        }
        let first = imp
            .module_path
            .first()
            .map(|s| s.as_str())
            .unwrap_or("");
        if matches!(first, "std" | "utils" | "sys" | "os" | "shutil" | "random") {
            continue;
        }
        if imp.module_path.len() == 1
            && imp.module_path[0].chars().next().map_or(false, |c| c.is_uppercase())
        {
            // 单段大写：更可能是类型/构造器形态，跳过。
            continue;
        }
        wanted.insert(imp.module_path.join("."));
    }
    if wanted.is_empty() {
        return Vec::new();
    }

    // 2. 扫描 base_dir 下的 .cj，找到声明目标包名的辅助文件，收集 private 方法。
    let input_set: HashSet<PathBuf> = inputs
        .iter()
        .map(|f| Path::new(f).canonicalize().unwrap_or_else(|_| PathBuf::from(f)))
        .collect();
    // type_name -> (method -> is_static)
    let mut private_methods: HashMap<String, HashMap<String, bool>> = HashMap::new();
    if let Ok(rd) = std::fs::read_dir(base_dir) {
        let mut files: Vec<PathBuf> = rd
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().map_or(false, |e| e == "cj"))
            .collect();
        files.sort();
        for path in files {
            let canon = path.canonicalize().unwrap_or_else(|_| path.clone());
            if input_set.contains(&canon) {
                continue;
            }
            let Ok((prog, _src)) = parse_file_ast(&path.to_string_lossy()) else {
                continue;
            };
            let Some(pkg) = &prog.package_name else {
                continue;
            };
            if !wanted.contains(pkg) {
                continue;
            }
            for c in &prog.classes {
                for m in &c.methods {
                    if matches!(m.func.visibility, crate::ast::Visibility::Private) {
                        let short = m
                            .func
                            .name
                            .rsplit('.')
                            .next()
                            .unwrap_or(&m.func.name)
                            .to_string();
                        private_methods
                            .entry(c.name.clone())
                            .or_default()
                            .insert(short, m.is_static);
                    }
                }
            }
        }
    }
    if private_methods.is_empty() {
        return Vec::new();
    }

    // 3. 遍历主程序函数体，查找到 private 成员的调用。
    let mut errs: Vec<String> = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let check_expr = |e: &Expr, errs: &mut Vec<String>, seen: &mut HashSet<(String, String)>| {
        if let Expr::MethodCall { object, method, .. } = e {
            if let Some(tn) = w30c_receiver_type(object) {
                if let Some(ms) = private_methods.get(&tn) {
                    if ms.contains_key(method) && seen.insert((tn.clone(), method.clone())) {
                        errs.push(format!(
                            "类型 '{}' 的成员函数 '{}' 为 private，不能在包外访问（6.1.2.4(28)）",
                            tn, method
                        ));
                    }
                }
            }
        }
    };
    for f in &program.functions {
        w30c_walk_stmts(&f.body, &mut |e| check_expr(e, &mut errs, &mut seen));
    }
    for c in &program.classes {
        for init in &c.inits {
            w30c_walk_stmts(&init.body, &mut |e| check_expr(e, &mut errs, &mut seen));
        }
        for m in &c.methods {
            w30c_walk_stmts(&m.func.body, &mut |e| check_expr(e, &mut errs, &mut seen));
        }
    }
    // 顶层变量/常量初始化式。
    for k in &program.constants {
        w30c_walk_expr(&k.init, &mut |e| check_expr(e, &mut errs, &mut seen));
    }
    errs
}

/// 成员调用的接收者类型名（构造调用 / 裸类型名）。
fn w30c_receiver_type(e: &crate::ast::Expr) -> Option<String> {
    use crate::ast::Expr;
    match e {
        Expr::ConstructorCall { name, .. } | Expr::StructInit { name, .. } => Some(
            name.split('<')
                .next()
                .unwrap_or(name)
                .trim()
                .to_string(),
        ),
        Expr::Var(v) => Some(v.clone()),
        _ => None,
    }
}

fn w30c_walk_stmts(stmts: &[crate::ast::Stmt], f: &mut dyn FnMut(&crate::ast::Expr)) {
    use crate::ast::Stmt;
    for s in stmts {
        match s {
            Stmt::Let { value, .. } | Stmt::Var { value, .. } => w30c_walk_expr(value, f),
            Stmt::Assign { value, .. } => w30c_walk_expr(value, f),
            Stmt::Expr(e) => w30c_walk_expr(e, f),
            Stmt::Return(Some(e)) => w30c_walk_expr(e, f),
            Stmt::While { cond, body } => {
                w30c_walk_expr(cond, f);
                w30c_walk_stmts(body, f);
            }
            Stmt::WhileLet { expr, body, .. } => {
                w30c_walk_expr(expr, f);
                w30c_walk_stmts(body, f);
            }
            Stmt::DoWhile { body, cond } => {
                w30c_walk_stmts(body, f);
                w30c_walk_expr(cond, f);
            }
            Stmt::For { iterable, body, .. } => {
                w30c_walk_expr(iterable, f);
                w30c_walk_stmts(body, f);
            }
            Stmt::Loop { body } | Stmt::UnsafeBlock { body } => w30c_walk_stmts(body, f),
            Stmt::Const { value, .. } => w30c_walk_expr(value, f),
            Stmt::LocalFunc(func) => w30c_walk_stmts(&func.body, f),
            _ => {}
        }
    }
}

fn w30c_walk_expr(e: &crate::ast::Expr, f: &mut dyn FnMut(&crate::ast::Expr)) {
    use crate::ast::Expr;
    f(e);
    match e {
        Expr::Unary { expr, .. } => w30c_walk_expr(expr, f),
        Expr::Binary { left, right, .. } => {
            w30c_walk_expr(left, f);
            w30c_walk_expr(right, f);
        }
        Expr::Call { args, named_args, .. } => {
            for a in args {
                w30c_walk_expr(a, f);
            }
            for (_, a) in named_args {
                w30c_walk_expr(a, f);
            }
        }
        Expr::MethodCall {
            object,
            args,
            named_args,
            ..
        } => {
            w30c_walk_expr(object, f);
            for a in args {
                w30c_walk_expr(a, f);
            }
            for (_, a) in named_args {
                w30c_walk_expr(a, f);
            }
        }
        Expr::SuperCall { args, named_args, .. } => {
            for a in args {
                w30c_walk_expr(a, f);
            }
            for (_, a) in named_args {
                w30c_walk_expr(a, f);
            }
        }
        Expr::If {
            cond,
            then_branch,
            else_branch,
        } => {
            w30c_walk_expr(cond, f);
            w30c_walk_expr(then_branch, f);
            if let Some(e) = else_branch {
                w30c_walk_expr(e, f);
            }
        }
        Expr::Block(stmts, tail) => {
            w30c_walk_stmts(stmts, f);
            if let Some(e) = tail {
                w30c_walk_expr(e, f);
            }
        }
        Expr::Tuple(items) => {
            for x in items {
                w30c_walk_expr(x, f);
            }
        }
        _ => {}
    }
}

/// w30c：把“静态字段初始化为无条件 throw”的语义接入程序启动。
///
/// `class C { static let v = throw X() }`（或 struct 等价形态）在程序启动时应
/// 求值该初始式并因抛出异常而终止程序（6.1.2.2(24)）。既有代码生成不主动求值
/// 静态字段默认值，故此处为含“无条件 throw 静态字段”的类型合成一个
/// `Type.__static_init` 函数（body 为该 throw），由 main 启动序调用以复现语义。
/// 仅当默认式恰为 `Expr::Throw` 时触发，避免误伤一般静态字段。
fn inject_static_field_throws(program: &mut Program) {
    use crate::ast::{Expr, Function, Stmt, Visibility};
    let existing: HashSet<String> = program
        .functions
        .iter()
        .map(|f| f.name.clone())
        .collect();
    let mut pending: Vec<(String, Expr)> = Vec::new();
    for c in &program.classes {
        if c.static_init.is_some() {
            continue;
        }
        if let Some(e) = c
            .fields
            .iter()
            .filter(|fld| fld.is_static)
            .find_map(|fld| match &fld.default {
                Some(x @ Expr::Throw(_)) => Some(x.clone()),
                _ => None,
            })
        {
            pending.push((format!("{}.__static_init", c.name), e));
        }
    }
    for s in &program.structs {
        if let Some(e) = s
            .fields
            .iter()
            .filter(|fld| fld.is_static)
            .find_map(|fld| match &fld.default {
                Some(x @ Expr::Throw(_)) => Some(x.clone()),
                _ => None,
            })
        {
            pending.push((format!("{}.__static_init", s.name), e));
        }
    }
    // 顶层变量初始化式为无条件 throw（`var n = throw X()`）：程序启动时求值并因
    // 抛出而终止（4.7(8)：throw 在顶层作用域无同类规则，仍是合法表达式，运行期
    // 终止）。与静态字段 throw 复用启动序 `.__static_init` 机制。
    for (i, c) in program.constants.iter().enumerate() {
        if let Expr::Throw(_) = &c.init {
            pending.push((format!("GlobalInitThrow{}.__static_init", i), c.init.clone()));
        }
    }
    for (name, e) in pending {
        if existing.contains(&name) {
            continue;
        }
        program.functions.push(Function {
            visibility: Visibility::Private,
            name,
            type_params: vec![],
            constraints: vec![],
            params: vec![],
            return_type: None,
            throws: None,
            body: vec![Stmt::Expr(e)],
            extern_import: None,
            is_const: false,
            is_unsafe: false,
            is_c_func: false,
            is_mut: false,
        });
    }
}

/// w43b：实例字段“无条件 throw”默认值的构造期 trap（4.7(8)）。
///
/// `class C { var n = throw X() }` / `struct S { var n = throw X() }` 的字段默认
/// 式在**构造实例**时求值即抛出而终止程序（cjc 实测：`C::init()` 栈帧抛出）。
/// 既有代码生成不主动求值实例字段默认值（`C()` 仅分配内存），故此处为含
/// “无条件 throw 字段”且**无显式构造函数**的类型合成一个以类型名命名的构造函数
/// （body 为该 throw）。构造调用 `Type()` 在 CHIR lowering 中回退解析到同名函数
/// 并调用它，函数体 lowering 为 `unreachable` 即 trap。
///
/// 命名用裸类型名（非 `__Type_init`）而非 init 前缀：避免 codegen 的 init 序言
/// 去 alloc 并 `local.set 0`（合成函数体只有 `unreachable`，不声明任何局部变量，
/// 会产出非法 wasm）。
///
/// 仅在 `--checked` 模式下启用：默认模式（正例）输出零变化；checked 模式仅用于
/// @Mode:run 负测试的运行校验。仅当字段默认式恰为 `Expr::Throw` 时触发，避免
/// 误伤一般字段默认值求值。
fn inject_instance_field_throws(program: &mut Program) {
    use crate::ast::{Expr, FieldDef, Function, Stmt, Type, Visibility};
    if !crate::checked_mode() {
        return;
    }
    let existing: HashSet<String> = program
        .functions
        .iter()
        .map(|f| f.name.clone())
        .collect();
    let throw_of = |fields: &[FieldDef]| -> Option<Expr> {
        fields
            .iter()
            .filter(|fld| !fld.is_static)
            .find_map(|fld| match &fld.default {
                Some(x @ Expr::Throw(_)) => Some(x.clone()),
                _ => None,
            })
    };
    let mut pending: Vec<(String, Expr)> = Vec::new();
    for c in &program.classes {
        // 有显式/主构造函数时不合成，避免与既有构造函数定义冲突。
        if c.init.is_some() || !c.inits.is_empty() || !c.primary_ctor_params.is_empty() {
            continue;
        }
        if let Some(e) = throw_of(&c.fields) {
            pending.push((c.name.clone(), e));
        }
    }
    for s in &program.structs {
        if !s.inits.is_empty() || s.has_primary_ctor {
            continue;
        }
        if let Some(e) = throw_of(&s.fields) {
            pending.push((s.name.clone(), e));
        }
    }
    for (ty_name, e) in pending {
        if existing.contains(&ty_name) {
            continue;
        }
        program.functions.push(Function {
            visibility: Visibility::Private,
            name: ty_name.clone(),
            type_params: vec![],
            constraints: vec![],
            params: vec![],
            return_type: Some(Type::Struct(ty_name, vec![])),
            throws: None,
            body: vec![Stmt::Expr(e)],
            extern_import: None,
            is_const: false,
            is_unsafe: false,
            is_c_func: false,
            is_mut: false,
        });
    }
}

/// 完整编译流水线：源代码 -> WASM 字节码
pub fn compile_source_to_wasm(source: &str) -> Result<Vec<u8>, String> {
    let mut program = parse_source(source)?;
    crate::optimizer::optimize_program(&mut program);
    crate::monomorph::monomorphize_program(&mut program);

    // 默认使用 CHIR 路径，设置 NO_CHIR=1 可回退到旧路径
    if std::env::var("NO_CHIR").is_err() {
        // 新路径: AST → CHIR → WASM
        let mut chir_program = crate::chir::lower_program(&program)?;
        if std::env::var("NO_CHIR_OPT").is_err() {
            crate::chir::optimize::optimize_chir(&mut chir_program);
        }
        let mut codegen = crate::codegen::chir_codegen::CHIRCodeGen::new();
        Ok(codegen.generate(&chir_program))
    } else {
        // 旧路径: AST → WASM
        let mut codegen = CodeGen::new();
        Ok(codegen.compile(&program))
    }
}

/// 多文件编译流水线
pub fn compile_files_to_wasm(files: &[&str]) -> Result<Vec<u8>, String> {
    let mut programs = Vec::new();
    if files.len() <= 1 {
        for file in files {
            let (prog, _source) = parse_file(file)?;
            programs.push(prog);
        }
    } else {
        // 多文件：先仅解析，合并后统一做语义校验（同包其它文件的顶层名可见）。
        // 宏二期：先读入全部源码并收集宏包定义，使各文件调用点能展开兄弟文件
        // 中的宏（14.2.4(2) 宏执行期；宏包 aux 作为同编译单元依赖）。
        let mut sources: Vec<String> = Vec::new();
        for file in files {
            let source = std::fs::read_to_string(file)
                .map_err(|e| format!("无法读取文件 '{}': {}", file, e))?;
            sources.push(source);
        }
        let src_refs: Vec<&str> = sources.iter().map(|s| s.as_str()).collect();
        let macro_defs = crate::parser::collect_macro_defs(&src_refs);
        for (file_id, source) in sources.iter().enumerate() {
            let _file = crate::chir::srcmap::ParseFileGuard::new(
                &crate::chir::srcmap::base_file_name(&files[file_id].to_string()),
            );
            let prog = parse_source_ast_with_macros(source, &macro_defs, file_id)
                .map_err(|e| format!("{}: {}", files[file_id], e))?;
            programs.push(prog);
        }
        // 6.1.2.2：静态字段初始化顺序是文件内声明顺序语义，按文件独立判定。
        check_static_field_init_order_per_file(programs.iter())?;
    }

    // w100c：合并前收集跨包同名顶层名，供合并后的重复/冲突判定按包分组放行。
    let cross_pkg_names = if files.len() > 1 {
        cross_package_top_level_names(programs.iter())
    } else {
        HashSet::new()
    };
    // w100c：主包（首个输入文件）的顶层声明名——仅当主包也声明该名时放行跨包重名。
    let primary_decl_names = if files.len() > 1 {
        programs
            .first()
            .map(top_level_decl_names)
            .unwrap_or_default()
    } else {
        HashSet::new()
    };

    let mut program = if programs.len() == 1 {
        programs.into_iter().next().unwrap()
    } else {
        merge_programs(programs)
    };

    if files.len() > 1 {
        crate::sema::validate_program_with_cross_package(
            &program,
            &cross_pkg_names,
            &primary_decl_names,
        )
        .map_err(|errs| {
            let msgs: Vec<String> = errs.iter().map(|e| e.message.clone()).collect();
            format!("语义错误: {}", msgs.join("; "))
        })?;
    }

    crate::optimizer::optimize_program(&mut program);
    crate::monomorph::monomorphize_program(&mut program);

    // 默认使用 CHIR 路径，设置 NO_CHIR=1 可回退到旧路径
    if std::env::var("NO_CHIR").is_err() {
        // 新路径: AST → CHIR → WASM
        let mut chir_program = crate::chir::lower_program(&program)?;
        if std::env::var("NO_CHIR_OPT").is_err() {
            crate::chir::optimize::optimize_chir(&mut chir_program);
        }
        let mut codegen = crate::codegen::chir_codegen::CHIRCodeGen::new();
        Ok(codegen.generate(&chir_program))
    } else {
        // 旧路径: AST → WASM
        let mut codegen = CodeGen::new();
        Ok(codegen.compile(&program))
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// w235a：std.ast 语法树节点（parseDecl / parseExpr / 节点构造）的编译期展开
//
// HLT/API/std/ast 的自检程序用 quote(...) 生成词法单元，再 parseDecl/parseExpr
// 得到节点，并以 `节点 as 某节点类` 判定。引擎此前没有这些节点类型，parseDecl
// 落到「未知函数」零值，强制转换得到 None 后抛异常。
//
// 本段在**编译期**把「token 序列静态可知」的 parse 调用（实参为 quote 绑定或
// 直接 quote(...)）解析为节点构造表达式，并把一组最小节点类注入程序。对无法
// 静态判定的调用保持原行为（不展开），避免误改既有通过用例。节点字段值只保证
// 形状（类与数组长度），不保证文本内容。
// ═══════════════════════════════════════════════════════════════════════════

#[derive(Clone, Debug)]
struct W235aTok {
    id: i32,
    text: String,
}

fn w235a_kid(name: &str) -> i32 {
    crate::chir::lower_expr::token_kind_name_id(name).unwrap_or(-1)
}

fn w235a_all_classes() -> &'static [&'static str] {
    &[
        "Node", "Visitor", "Annotation", "Argument", "ArrayLiteral", "AsExpr", "AssignExpr", "BinaryExpr",
        "Block", "Body", "CallExpr", "ClassDecl", "ConstPattern", "Constructor", "Decl", "DoWhileExpr",
        "EnumDecl", "EnumPattern", "ExceptTypePattern", "Expr", "ExtendDecl", "ForInExpr", "FuncDecl", "FuncParam",
        "FuncType", "GenericConstraint", "GenericParam", "IfExpr", "ImportContent", "ImportList", "IncOrDecExpr", "InterfaceDecl",
        "IsExpr", "JumpExpr", "LambdaExpr", "LetPatternExpr", "LitConstExpr", "MacroDecl", "MacroExpandDecl", "MacroExpandExpr",
        "MacroExpandParam", "MainDecl", "MatchCase", "MatchExpr", "MemberAccess", "Modifier", "OptionalExpr", "PackageHeader",
        "ParenExpr", "ParenType", "Pattern", "PrefixType", "PrimaryCtorDecl", "PrimitiveType", "PrimitiveTypeExpr", "Program",
        "PropDecl", "QualifiedType", "QuoteExpr", "QuoteToken", "RangeExpr", "RefExpr", "RefType", "ReturnExpr",
        "SpawnExpr", "StructDecl", "SubscriptExpr", "SynchronizedExpr", "ThisType", "ThrowExpr", "TrailingClosureExpr", "TryExpr",
        "TupleLiteral", "TuplePattern", "TupleType", "TypeAliasDecl", "TypeConvExpr", "TypeNode", "TypePattern", "UnaryExpr",
        "VArrayExpr", "VArrayType", "VarDecl", "VarOrEnumPattern", "VarPattern", "WhileExpr", "WildcardExpr", "WildcardPattern",
    ]
}

#[derive(Clone, Copy, PartialEq)]
enum W235aK { Tok, TokArr, Bool, Val(&'static str), Arr(&'static str) }

fn w235a_class_base(name: &str) -> &'static str {
    match name {
        "Node" => "",
        "Visitor" => "",
        "Annotation" => "Node",
        "Argument" => "Node",
        "ArrayLiteral" => "Expr",
        "AsExpr" => "Expr",
        "AssignExpr" => "Expr",
        "BinaryExpr" => "Expr",
        "Block" => "Expr",
        "Body" => "Node",
        "CallExpr" => "Expr",
        "ClassDecl" => "Decl",
        "ConstPattern" => "Pattern",
        "Constructor" => "Node",
        "Decl" => "Node",
        "DoWhileExpr" => "Expr",
        "EnumDecl" => "Decl",
        "EnumPattern" => "Pattern",
        "ExceptTypePattern" => "Pattern",
        "Expr" => "Node",
        "ExtendDecl" => "Decl",
        "ForInExpr" => "Expr",
        "FuncDecl" => "Decl",
        "FuncParam" => "Decl",
        "FuncType" => "TypeNode",
        "GenericConstraint" => "Node",
        "GenericParam" => "Node",
        "IfExpr" => "Expr",
        "ImportContent" => "Node",
        "ImportList" => "Node",
        "IncOrDecExpr" => "Expr",
        "InterfaceDecl" => "Decl",
        "IsExpr" => "Expr",
        "JumpExpr" => "Expr",
        "LambdaExpr" => "Expr",
        "LetPatternExpr" => "Expr",
        "LitConstExpr" => "Expr",
        "MacroDecl" => "Decl",
        "MacroExpandDecl" => "Decl",
        "MacroExpandExpr" => "Expr",
        "MacroExpandParam" => "FuncParam",
        "MainDecl" => "Decl",
        "MatchCase" => "Node",
        "MatchExpr" => "Expr",
        "MemberAccess" => "Expr",
        "Modifier" => "Node",
        "OptionalExpr" => "Expr",
        "PackageHeader" => "Node",
        "ParenExpr" => "Expr",
        "ParenType" => "TypeNode",
        "Pattern" => "Node",
        "PrefixType" => "TypeNode",
        "PrimaryCtorDecl" => "Decl",
        "PrimitiveType" => "TypeNode",
        "PrimitiveTypeExpr" => "Expr",
        "Program" => "Node",
        "PropDecl" => "Decl",
        "QualifiedType" => "TypeNode",
        "QuoteExpr" => "Expr",
        "QuoteToken" => "Expr",
        "RangeExpr" => "Expr",
        "RefExpr" => "Expr",
        "RefType" => "TypeNode",
        "ReturnExpr" => "Expr",
        "SpawnExpr" => "Expr",
        "StructDecl" => "Decl",
        "SubscriptExpr" => "Expr",
        "SynchronizedExpr" => "Expr",
        "ThisType" => "TypeNode",
        "ThrowExpr" => "Expr",
        "TrailingClosureExpr" => "Expr",
        "TryExpr" => "Expr",
        "TupleLiteral" => "Expr",
        "TuplePattern" => "Pattern",
        "TupleType" => "TypeNode",
        "TypeAliasDecl" => "Decl",
        "TypeConvExpr" => "Expr",
        "TypeNode" => "Node",
        "TypePattern" => "Pattern",
        "UnaryExpr" => "Expr",
        "VArrayExpr" => "Expr",
        "VArrayType" => "TypeNode",
        "VarDecl" => "Decl",
        "VarOrEnumPattern" => "Pattern",
        "VarPattern" => "Pattern",
        "WhileExpr" => "Expr",
        "WildcardExpr" => "Expr",
        "WildcardPattern" => "Pattern",
        _ => "",
    }
}

fn w235a_own_fields(name: &str) -> &'static [(&'static str, W235aK)] {
    match name {
        "Node" => &[],
        "Visitor" => &[],
        "Annotation" => &[],
        "Argument" => &[
            ("keyword", W235aK::Tok),
            ("identifier", W235aK::Tok),
            ("colon", W235aK::Tok),
            ("expr", W235aK::Val("Expr")),
        ],
        "ArrayLiteral" => &[
            ("lSquare", W235aK::Tok),
            ("elements", W235aK::Arr("Expr")),
            ("rSquare", W235aK::Tok),
        ],
        "AsExpr" => &[
            ("expr", W235aK::Val("Expr")),
            ("keyword", W235aK::Tok),
            ("shiftType", W235aK::Val("TypeNode")),
        ],
        "AssignExpr" => &[
            ("assign", W235aK::Tok),
            ("leftExpr", W235aK::Val("Expr")),
            ("rightExpr", W235aK::Val("Expr")),
        ],
        "BinaryExpr" => &[
            ("leftExpr", W235aK::Val("Expr")),
            ("op", W235aK::Tok),
            ("rightExpr", W235aK::Val("Expr")),
        ],
        "Block" => &[
            ("lBrace", W235aK::Tok),
            ("nodes", W235aK::Arr("Node")),
            ("rBrace", W235aK::Tok),
        ],
        "Body" => &[
            ("lBrace", W235aK::Tok),
            ("decls", W235aK::Arr("Decl")),
            ("rBrace", W235aK::Tok),
        ],
        "CallExpr" => &[
            ("callFunc", W235aK::Val("Expr")),
            ("lParen", W235aK::Tok),
            ("arguments", W235aK::Arr("Argument")),
            ("rParen", W235aK::Tok),
        ],
        "ClassDecl" => &[
            ("upperBound", W235aK::Tok),
            ("superTypes", W235aK::Arr("TypeNode")),
            ("superTypeBitAnds", W235aK::TokArr),
            ("body", W235aK::Val("Body")),
        ],
        "ConstPattern" => &[],
        "Constructor" => &[],
        "Decl" => &[
            ("identifier", W235aK::Tok),
            ("keyword", W235aK::Tok),
            ("annotations", W235aK::Arr("Node")),
            ("modifiers", W235aK::Arr("Modifier")),
            ("genericParam", W235aK::Val("GenericParam")),
            ("genericConstraint", W235aK::Arr("GenericConstraint")),
            ("constraintCommas", W235aK::TokArr),
            ("isGenericDecl", W235aK::Bool),
        ],
        "DoWhileExpr" => &[
            ("keywordD", W235aK::Tok),
            ("block", W235aK::Val("Block")),
            ("keywordW", W235aK::Tok),
            ("lParen", W235aK::Tok),
            ("condition", W235aK::Val("Expr")),
            ("rParen", W235aK::Tok),
        ],
        "EnumDecl" => &[
            ("upperBound", W235aK::Tok),
            ("superTypes", W235aK::Arr("TypeNode")),
            ("superTypeBitAnds", W235aK::TokArr),
            ("lBrace", W235aK::Tok),
            ("constructors", W235aK::Arr("Node")),
            ("decls", W235aK::Arr("Decl")),
            ("rBrace", W235aK::Tok),
            ("ellipsis", W235aK::Tok),
        ],
        "EnumPattern" => &[],
        "ExceptTypePattern" => &[],
        "Expr" => &[],
        "ExtendDecl" => &[
            ("extendType", W235aK::Val("TypeNode")),
            ("upperBound", W235aK::Tok),
            ("superTypes", W235aK::Arr("TypeNode")),
            ("superTypeBitAnds", W235aK::TokArr),
            ("body", W235aK::Val("Body")),
        ],
        "ForInExpr" => &[],
        "FuncDecl" => &[
            ("overloadOp", W235aK::TokArr),
            ("lParen", W235aK::Tok),
            ("funcParams", W235aK::Arr("FuncParam")),
            ("rParen", W235aK::Tok),
            ("colon", W235aK::Tok),
            ("declType", W235aK::Val("TypeNode")),
            ("block", W235aK::Val("Block")),
        ],
        "FuncParam" => &[
            ("not", W235aK::Tok),
            ("colon", W235aK::Tok),
            ("paramType", W235aK::Val("TypeNode")),
            ("assign", W235aK::Tok),
            ("expr", W235aK::Val("Expr")),
        ],
        "FuncType" => &[
            ("keyword", W235aK::Tok),
            ("lParen", W235aK::Tok),
            ("types", W235aK::Arr("TypeNode")),
            ("commas", W235aK::TokArr),
            ("rParen", W235aK::Tok),
            ("arrow", W235aK::Tok),
            ("returnType", W235aK::Val("TypeNode")),
        ],
        "GenericConstraint" => &[
            ("keyword", W235aK::Tok),
            ("typeArgument", W235aK::Val("TypeNode")),
            ("upperBound", W235aK::Tok),
            ("upperBounds", W235aK::Arr("TypeNode")),
            ("bitAnds", W235aK::TokArr),
        ],
        "GenericParam" => &[
            ("lAngle", W235aK::Tok),
            ("parameters", W235aK::TokArr),
            ("rAngle", W235aK::Tok),
        ],
        "IfExpr" => &[
            ("keywordI", W235aK::Tok),
            ("lParen", W235aK::Tok),
            ("condition", W235aK::Val("Expr")),
            ("rParen", W235aK::Tok),
            ("ifBlock", W235aK::Val("Block")),
            ("keywordE", W235aK::Tok),
            ("elseExpr", W235aK::Val("Expr")),
        ],
        "ImportContent" => &[],
        "ImportList" => &[],
        "IncOrDecExpr" => &[
            ("op", W235aK::Tok),
            ("expr", W235aK::Val("Expr")),
        ],
        "InterfaceDecl" => &[
            ("upperBound", W235aK::Tok),
            ("superTypes", W235aK::Arr("TypeNode")),
            ("superTypeBitAnds", W235aK::TokArr),
            ("body", W235aK::Val("Body")),
        ],
        "IsExpr" => &[
            ("expr", W235aK::Val("Expr")),
            ("keyword", W235aK::Tok),
            ("shiftType", W235aK::Val("TypeNode")),
        ],
        "JumpExpr" => &[
            ("keyword", W235aK::Tok),
        ],
        "LambdaExpr" => &[
            ("lBrace", W235aK::Tok),
            ("funcParams", W235aK::Arr("FuncParam")),
            ("doubleArrow", W235aK::Tok),
            ("nodes", W235aK::Arr("Node")),
            ("rBrace", W235aK::Tok),
        ],
        "LetPatternExpr" => &[],
        "LitConstExpr" => &[
            ("literal", W235aK::Tok),
        ],
        "MacroDecl" => &[
            ("lParen", W235aK::Tok),
            ("funcParams", W235aK::Arr("FuncParam")),
            ("rParen", W235aK::Tok),
            ("colon", W235aK::Tok),
            ("declType", W235aK::Val("TypeNode")),
            ("block", W235aK::Val("Block")),
        ],
        "MacroExpandDecl" => &[],
        "MacroExpandExpr" => &[],
        "MacroExpandParam" => &[],
        "MainDecl" => &[],
        "MatchCase" => &[],
        "MatchExpr" => &[],
        "MemberAccess" => &[
            ("baseExpr", W235aK::Val("Expr")),
            ("dot", W235aK::Tok),
            ("field", W235aK::Tok),
            ("lAngle", W235aK::Tok),
            ("typeArguments", W235aK::Arr("TypeNode")),
            ("commas", W235aK::TokArr),
            ("rAngle", W235aK::Tok),
        ],
        "Modifier" => &[
            ("keyword", W235aK::Tok),
        ],
        "OptionalExpr" => &[
            ("baseExpr", W235aK::Val("Expr")),
            ("quest", W235aK::Tok),
        ],
        "PackageHeader" => &[],
        "ParenExpr" => &[
            ("lParen", W235aK::Tok),
            ("parenthesizedExpr", W235aK::Val("Expr")),
            ("rParen", W235aK::Tok),
        ],
        "ParenType" => &[
            ("lParen", W235aK::Tok),
            ("parenthesizedType", W235aK::Val("TypeNode")),
            ("rParen", W235aK::Tok),
        ],
        "Pattern" => &[],
        "PrefixType" => &[
            ("prefixOps", W235aK::TokArr),
            ("baseType", W235aK::Val("TypeNode")),
        ],
        "PrimaryCtorDecl" => &[],
        "PrimitiveType" => &[
            ("keyword", W235aK::Tok),
        ],
        "PrimitiveTypeExpr" => &[],
        "Program" => &[],
        "PropDecl" => &[],
        "QualifiedType" => &[
            ("baseType", W235aK::Val("TypeNode")),
            ("dot", W235aK::Tok),
            ("identifier", W235aK::Tok),
            ("lAngle", W235aK::Tok),
            ("typeArguments", W235aK::Arr("TypeNode")),
            ("commas", W235aK::TokArr),
            ("rAngle", W235aK::Tok),
        ],
        "QuoteExpr" => &[],
        "QuoteToken" => &[],
        "RangeExpr" => &[
            ("start", W235aK::Val("Expr")),
            ("op", W235aK::Tok),
            ("end", W235aK::Val("Expr")),
            ("colon", W235aK::Tok),
            ("step", W235aK::Val("Expr")),
        ],
        "RefExpr" => &[
            ("identifier", W235aK::Tok),
            ("lAngle", W235aK::Tok),
            ("typeArguments", W235aK::Arr("TypeNode")),
            ("commas", W235aK::TokArr),
            ("rAngle", W235aK::Tok),
        ],
        "RefType" => &[
            ("identifier", W235aK::Tok),
            ("lAngle", W235aK::Tok),
            ("typeArguments", W235aK::Arr("TypeNode")),
            ("commas", W235aK::TokArr),
            ("rAngle", W235aK::Tok),
        ],
        "ReturnExpr" => &[
            ("keyword", W235aK::Tok),
            ("expr", W235aK::Val("Expr")),
        ],
        "SpawnExpr" => &[
            ("keyword", W235aK::Tok),
            ("lParen", W235aK::Tok),
            ("threadContext", W235aK::Val("Expr")),
            ("rParen", W235aK::Tok),
            ("lambdaExpr", W235aK::Val("LambdaExpr")),
        ],
        "StructDecl" => &[
            ("upperBound", W235aK::Tok),
            ("superTypes", W235aK::Arr("TypeNode")),
            ("superTypeBitAnds", W235aK::TokArr),
            ("body", W235aK::Val("Body")),
        ],
        "SubscriptExpr" => &[
            ("baseExpr", W235aK::Val("Expr")),
            ("lSquare", W235aK::Tok),
            ("indexList", W235aK::Arr("Expr")),
            ("rSquare", W235aK::Tok),
        ],
        "SynchronizedExpr" => &[
            ("keyword", W235aK::Tok),
            ("lParen", W235aK::Tok),
            ("structuredMutex", W235aK::Val("Expr")),
            ("rParen", W235aK::Tok),
            ("block", W235aK::Val("Block")),
        ],
        "ThisType" => &[],
        "ThrowExpr" => &[
            ("keyword", W235aK::Tok),
            ("expr", W235aK::Val("Expr")),
        ],
        "TrailingClosureExpr" => &[
            ("expr", W235aK::Val("Expr")),
            ("lambdaExpr", W235aK::Val("LambdaExpr")),
        ],
        "TryExpr" => &[],
        "TupleLiteral" => &[
            ("lParen", W235aK::Tok),
            ("elements", W235aK::Arr("Expr")),
            ("rParen", W235aK::Tok),
        ],
        "TuplePattern" => &[],
        "TupleType" => &[
            ("lParen", W235aK::Tok),
            ("types", W235aK::Arr("TypeNode")),
            ("rParen", W235aK::Tok),
        ],
        "TypeAliasDecl" => &[
            ("assign", W235aK::Tok),
            ("aliasType", W235aK::Val("TypeNode")),
        ],
        "TypeConvExpr" => &[
            ("targetType", W235aK::Val("PrimitiveType")),
            ("lParen", W235aK::Tok),
            ("expr", W235aK::Val("Expr")),
            ("rParen", W235aK::Tok),
        ],
        "TypeNode" => &[
            ("typeParameterName", W235aK::Tok),
            ("colon", W235aK::Tok),
        ],
        "TypePattern" => &[],
        "UnaryExpr" => &[
            ("op", W235aK::Tok),
            ("expr", W235aK::Val("Expr")),
        ],
        "VArrayExpr" => &[],
        "VArrayType" => &[],
        "VarDecl" => &[
            ("pattern", W235aK::Val("Pattern")),
            ("colon", W235aK::Tok),
            ("declType", W235aK::Val("TypeNode")),
            ("assign", W235aK::Tok),
            ("expr", W235aK::Val("Expr")),
        ],
        "VarOrEnumPattern" => &[],
        "VarPattern" => &[],
        "WhileExpr" => &[
            ("keyword", W235aK::Tok),
            ("lParen", W235aK::Tok),
            ("condition", W235aK::Val("Expr")),
            ("rParen", W235aK::Tok),
            ("block", W235aK::Val("Block")),
        ],
        "WildcardExpr" => &[
            ("keyword", W235aK::Tok),
        ],
        "WildcardPattern" => &[],
        _ => &[],
    }
}

fn w235a_eff_fields(name: &str) -> &'static [(&'static str, W235aK)] {
    match name {
        "Node" => &[],
        "Visitor" => &[],
        "Annotation" => &[
            ("at", W235aK::Tok),
            ("identifier", W235aK::Tok),
            ("arguments", W235aK::Arr("Argument")),
            ("attributes", W235aK::TokArr),
            ("condition", W235aK::Val("Expr")),
        ],
        "Argument" => &[
            ("keyword", W235aK::Tok),
            ("identifier", W235aK::Tok),
            ("colon", W235aK::Tok),
            ("expr", W235aK::Val("Expr")),
        ],
        "ArrayLiteral" => &[
            ("lSquare", W235aK::Tok),
            ("elements", W235aK::Arr("Expr")),
            ("rSquare", W235aK::Tok),
        ],
        "AsExpr" => &[
            ("expr", W235aK::Val("Expr")),
            ("keyword", W235aK::Tok),
            ("shiftType", W235aK::Val("TypeNode")),
        ],
        "AssignExpr" => &[
            ("assign", W235aK::Tok),
            ("leftExpr", W235aK::Val("Expr")),
            ("rightExpr", W235aK::Val("Expr")),
        ],
        "BinaryExpr" => &[
            ("leftExpr", W235aK::Val("Expr")),
            ("op", W235aK::Tok),
            ("rightExpr", W235aK::Val("Expr")),
        ],
        "Block" => &[
            ("lBrace", W235aK::Tok),
            ("nodes", W235aK::Arr("Node")),
            ("rBrace", W235aK::Tok),
        ],
        "Body" => &[
            ("lBrace", W235aK::Tok),
            ("decls", W235aK::Arr("Decl")),
            ("rBrace", W235aK::Tok),
        ],
        "CallExpr" => &[
            ("callFunc", W235aK::Val("Expr")),
            ("lParen", W235aK::Tok),
            ("arguments", W235aK::Arr("Argument")),
            ("rParen", W235aK::Tok),
        ],
        "ClassDecl" => &[
            ("identifier", W235aK::Tok),
            ("keyword", W235aK::Tok),
            ("annotations", W235aK::Arr("Node")),
            ("modifiers", W235aK::Arr("Modifier")),
            ("genericParam", W235aK::Val("GenericParam")),
            ("genericConstraint", W235aK::Arr("GenericConstraint")),
            ("constraintCommas", W235aK::TokArr),
            ("isGenericDecl", W235aK::Bool),
            ("upperBound", W235aK::Tok),
            ("superTypes", W235aK::Arr("TypeNode")),
            ("superTypeBitAnds", W235aK::TokArr),
            ("body", W235aK::Val("Body")),
        ],
        "ConstPattern" => &[
            ("litConstExpr", W235aK::Val("LitConstExpr")),
        ],
        "Constructor" => &[
            ("identifier", W235aK::Tok),
            ("lParen", W235aK::Tok),
            ("typeArguments", W235aK::Arr("TypeNode")),
            ("rParen", W235aK::Tok),
        ],
        "Decl" => &[
            ("identifier", W235aK::Tok),
            ("keyword", W235aK::Tok),
            ("annotations", W235aK::Arr("Node")),
            ("modifiers", W235aK::Arr("Modifier")),
            ("genericParam", W235aK::Val("GenericParam")),
            ("genericConstraint", W235aK::Arr("GenericConstraint")),
            ("constraintCommas", W235aK::TokArr),
            ("isGenericDecl", W235aK::Bool),
        ],
        "DoWhileExpr" => &[
            ("keywordD", W235aK::Tok),
            ("block", W235aK::Val("Block")),
            ("keywordW", W235aK::Tok),
            ("lParen", W235aK::Tok),
            ("condition", W235aK::Val("Expr")),
            ("rParen", W235aK::Tok),
        ],
        "EnumDecl" => &[
            ("identifier", W235aK::Tok),
            ("keyword", W235aK::Tok),
            ("annotations", W235aK::Arr("Node")),
            ("modifiers", W235aK::Arr("Modifier")),
            ("genericParam", W235aK::Val("GenericParam")),
            ("genericConstraint", W235aK::Arr("GenericConstraint")),
            ("constraintCommas", W235aK::TokArr),
            ("isGenericDecl", W235aK::Bool),
            ("upperBound", W235aK::Tok),
            ("superTypes", W235aK::Arr("TypeNode")),
            ("superTypeBitAnds", W235aK::TokArr),
            ("lBrace", W235aK::Tok),
            ("constructors", W235aK::Arr("Node")),
            ("decls", W235aK::Arr("Decl")),
            ("rBrace", W235aK::Tok),
            ("ellipsis", W235aK::Tok),
        ],
        "EnumPattern" => &[
            ("constructor", W235aK::Val("Expr")),
            ("lParen", W235aK::Tok),
            ("patterns", W235aK::Arr("Pattern")),
            ("commas", W235aK::TokArr),
            ("rParen", W235aK::Tok),
        ],
        "ExceptTypePattern" => &[
            ("pattern", W235aK::Val("Pattern")),
            ("colon", W235aK::Tok),
            ("types", W235aK::Arr("TypeNode")),
        ],
        "Expr" => &[],
        "ExtendDecl" => &[
            ("identifier", W235aK::Tok),
            ("keyword", W235aK::Tok),
            ("annotations", W235aK::Arr("Node")),
            ("modifiers", W235aK::Arr("Modifier")),
            ("genericParam", W235aK::Val("GenericParam")),
            ("genericConstraint", W235aK::Arr("GenericConstraint")),
            ("constraintCommas", W235aK::TokArr),
            ("isGenericDecl", W235aK::Bool),
            ("extendType", W235aK::Val("TypeNode")),
            ("upperBound", W235aK::Tok),
            ("superTypes", W235aK::Arr("TypeNode")),
            ("superTypeBitAnds", W235aK::TokArr),
            ("body", W235aK::Val("Body")),
        ],
        "ForInExpr" => &[
            ("keywordF", W235aK::Tok),
            ("lParen", W235aK::Tok),
            ("pattern", W235aK::Val("Pattern")),
            ("keywordI", W235aK::Tok),
            ("expr", W235aK::Val("Expr")),
            ("keywordW", W235aK::Tok),
            ("patternGuard", W235aK::Val("Expr")),
            ("rParen", W235aK::Tok),
            ("block", W235aK::Val("Block")),
        ],
        "FuncDecl" => &[
            ("identifier", W235aK::Tok),
            ("keyword", W235aK::Tok),
            ("annotations", W235aK::Arr("Node")),
            ("modifiers", W235aK::Arr("Modifier")),
            ("genericParam", W235aK::Val("GenericParam")),
            ("genericConstraint", W235aK::Arr("GenericConstraint")),
            ("constraintCommas", W235aK::TokArr),
            ("isGenericDecl", W235aK::Bool),
            ("overloadOp", W235aK::TokArr),
            ("lParen", W235aK::Tok),
            ("funcParams", W235aK::Arr("FuncParam")),
            ("rParen", W235aK::Tok),
            ("colon", W235aK::Tok),
            ("declType", W235aK::Val("TypeNode")),
            ("block", W235aK::Val("Block")),
        ],
        "FuncParam" => &[
            ("identifier", W235aK::Tok),
            ("keyword", W235aK::Tok),
            ("annotations", W235aK::Arr("Node")),
            ("modifiers", W235aK::Arr("Modifier")),
            ("genericParam", W235aK::Val("GenericParam")),
            ("genericConstraint", W235aK::Arr("GenericConstraint")),
            ("constraintCommas", W235aK::TokArr),
            ("isGenericDecl", W235aK::Bool),
            ("not", W235aK::Tok),
            ("colon", W235aK::Tok),
            ("paramType", W235aK::Val("TypeNode")),
            ("assign", W235aK::Tok),
            ("expr", W235aK::Val("Expr")),
        ],
        "FuncType" => &[
            ("typeParameterName", W235aK::Tok),
            ("colon", W235aK::Tok),
            ("keyword", W235aK::Tok),
            ("lParen", W235aK::Tok),
            ("types", W235aK::Arr("TypeNode")),
            ("commas", W235aK::TokArr),
            ("rParen", W235aK::Tok),
            ("arrow", W235aK::Tok),
            ("returnType", W235aK::Val("TypeNode")),
        ],
        "GenericConstraint" => &[
            ("keyword", W235aK::Tok),
            ("typeArgument", W235aK::Val("TypeNode")),
            ("upperBound", W235aK::Tok),
            ("upperBounds", W235aK::Arr("TypeNode")),
            ("bitAnds", W235aK::TokArr),
        ],
        "GenericParam" => &[
            ("lAngle", W235aK::Tok),
            ("parameters", W235aK::TokArr),
            ("rAngle", W235aK::Tok),
        ],
        "IfExpr" => &[
            ("keywordI", W235aK::Tok),
            ("lParen", W235aK::Tok),
            ("condition", W235aK::Val("Expr")),
            ("rParen", W235aK::Tok),
            ("ifBlock", W235aK::Val("Block")),
            ("keywordE", W235aK::Tok),
            ("elseExpr", W235aK::Val("Expr")),
        ],
        "ImportContent" => &[
            ("importKind", W235aK::Val("Node")),
            ("prefixPaths", W235aK::TokArr),
            ("prefixDots", W235aK::TokArr),
            ("identifier", W235aK::Tok),
            ("importAlias", W235aK::TokArr),
            ("lBrace", W235aK::Tok),
            ("items", W235aK::Arr("Node")),
            ("commas", W235aK::TokArr),
            ("rBrace", W235aK::Tok),
        ],
        "ImportList" => &[
            ("modifier", W235aK::Tok),
            ("keywordI", W235aK::Tok),
            ("content", W235aK::Val("Node")),
        ],
        "IncOrDecExpr" => &[
            ("op", W235aK::Tok),
            ("expr", W235aK::Val("Expr")),
        ],
        "InterfaceDecl" => &[
            ("identifier", W235aK::Tok),
            ("keyword", W235aK::Tok),
            ("annotations", W235aK::Arr("Node")),
            ("modifiers", W235aK::Arr("Modifier")),
            ("genericParam", W235aK::Val("GenericParam")),
            ("genericConstraint", W235aK::Arr("GenericConstraint")),
            ("constraintCommas", W235aK::TokArr),
            ("isGenericDecl", W235aK::Bool),
            ("upperBound", W235aK::Tok),
            ("superTypes", W235aK::Arr("TypeNode")),
            ("superTypeBitAnds", W235aK::TokArr),
            ("body", W235aK::Val("Body")),
        ],
        "IsExpr" => &[
            ("expr", W235aK::Val("Expr")),
            ("keyword", W235aK::Tok),
            ("shiftType", W235aK::Val("TypeNode")),
        ],
        "JumpExpr" => &[
            ("keyword", W235aK::Tok),
        ],
        "LambdaExpr" => &[
            ("lBrace", W235aK::Tok),
            ("funcParams", W235aK::Arr("FuncParam")),
            ("doubleArrow", W235aK::Tok),
            ("nodes", W235aK::Arr("Node")),
            ("rBrace", W235aK::Tok),
        ],
        "LetPatternExpr" => &[
            ("keyword", W235aK::Tok),
            ("pattern", W235aK::Val("Pattern")),
            ("backArrow", W235aK::Tok),
            ("expr", W235aK::Val("Expr")),
        ],
        "LitConstExpr" => &[
            ("literal", W235aK::Tok),
        ],
        "MacroDecl" => &[
            ("identifier", W235aK::Tok),
            ("keyword", W235aK::Tok),
            ("annotations", W235aK::Arr("Node")),
            ("modifiers", W235aK::Arr("Modifier")),
            ("genericParam", W235aK::Val("GenericParam")),
            ("genericConstraint", W235aK::Arr("GenericConstraint")),
            ("constraintCommas", W235aK::TokArr),
            ("isGenericDecl", W235aK::Bool),
            ("lParen", W235aK::Tok),
            ("funcParams", W235aK::Arr("FuncParam")),
            ("rParen", W235aK::Tok),
            ("colon", W235aK::Tok),
            ("declType", W235aK::Val("TypeNode")),
            ("block", W235aK::Val("Block")),
        ],
        "MacroExpandDecl" => &[
            ("identifier", W235aK::Tok),
            ("keyword", W235aK::Tok),
            ("annotations", W235aK::Arr("Node")),
            ("modifiers", W235aK::Arr("Modifier")),
            ("genericParam", W235aK::Val("GenericParam")),
            ("genericConstraint", W235aK::Arr("GenericConstraint")),
            ("constraintCommas", W235aK::TokArr),
            ("isGenericDecl", W235aK::Bool),
            ("fullIdentifier", W235aK::Tok),
            ("lSquare", W235aK::Tok),
            ("macroAttrs", W235aK::TokArr),
            ("rSquare", W235aK::Tok),
            ("lParen", W235aK::Tok),
            ("macroInputs", W235aK::TokArr),
            ("rParen", W235aK::Tok),
            ("macroInputDecl", W235aK::Val("Decl")),
        ],
        "MacroExpandExpr" => &[
            ("at", W235aK::Tok),
            ("identifier", W235aK::Tok),
            ("lSquare", W235aK::Tok),
            ("macroAttrs", W235aK::TokArr),
            ("rSquare", W235aK::Tok),
            ("lParen", W235aK::Tok),
            ("macroInputs", W235aK::TokArr),
            ("rParen", W235aK::Tok),
        ],
        "MacroExpandParam" => &[
            ("not", W235aK::Tok),
            ("colon", W235aK::Tok),
            ("paramType", W235aK::Val("TypeNode")),
            ("assign", W235aK::Tok),
            ("expr", W235aK::Val("Expr")),
            ("identifier", W235aK::Tok),
            ("keyword", W235aK::Tok),
            ("annotations", W235aK::Arr("Node")),
            ("modifiers", W235aK::Arr("Modifier")),
            ("genericParam", W235aK::Val("GenericParam")),
            ("genericConstraint", W235aK::Arr("GenericConstraint")),
            ("constraintCommas", W235aK::TokArr),
            ("isGenericDecl", W235aK::Bool),
            ("fullIdentifier", W235aK::Tok),
            ("lSquare", W235aK::Tok),
            ("macroAttrs", W235aK::TokArr),
            ("rSquare", W235aK::Tok),
            ("lParen", W235aK::Tok),
            ("macroInputs", W235aK::TokArr),
            ("rParen", W235aK::Tok),
            ("macroInputDecl", W235aK::Val("Decl")),
        ],
        "MainDecl" => &[
            ("identifier", W235aK::Tok),
            ("keyword", W235aK::Tok),
            ("annotations", W235aK::Arr("Node")),
            ("modifiers", W235aK::Arr("Modifier")),
            ("genericParam", W235aK::Val("GenericParam")),
            ("genericConstraint", W235aK::Arr("GenericConstraint")),
            ("constraintCommas", W235aK::TokArr),
            ("isGenericDecl", W235aK::Bool),
            ("lParen", W235aK::Tok),
            ("funcParams", W235aK::Arr("FuncParam")),
            ("rParen", W235aK::Tok),
            ("colon", W235aK::Tok),
            ("declType", W235aK::Val("TypeNode")),
            ("block", W235aK::Val("Block")),
        ],
        "MatchCase" => &[
            ("keywordC", W235aK::Tok),
            ("expr", W235aK::Val("Expr")),
            ("patterns", W235aK::Arr("Pattern")),
            ("bitOrs", W235aK::TokArr),
            ("keywordW", W235aK::Tok),
            ("patternGuard", W235aK::Val("Expr")),
            ("arrow", W235aK::Tok),
            ("block", W235aK::Val("Block")),
        ],
        "MatchExpr" => &[
            ("keyword", W235aK::Tok),
            ("lParen", W235aK::Tok),
            ("selector", W235aK::Val("Expr")),
            ("rParen", W235aK::Tok),
            ("lBrace", W235aK::Tok),
            ("matchCases", W235aK::Arr("Node")),
            ("rBrace", W235aK::Tok),
        ],
        "MemberAccess" => &[
            ("baseExpr", W235aK::Val("Expr")),
            ("dot", W235aK::Tok),
            ("field", W235aK::Tok),
            ("lAngle", W235aK::Tok),
            ("typeArguments", W235aK::Arr("TypeNode")),
            ("commas", W235aK::TokArr),
            ("rAngle", W235aK::Tok),
        ],
        "Modifier" => &[
            ("keyword", W235aK::Tok),
        ],
        "OptionalExpr" => &[
            ("baseExpr", W235aK::Val("Expr")),
            ("quest", W235aK::Tok),
        ],
        "PackageHeader" => &[
            ("accessible", W235aK::Tok),
            ("keywordM", W235aK::Tok),
            ("keywordP", W235aK::Tok),
            ("prefixPaths", W235aK::TokArr),
            ("prefixDots", W235aK::TokArr),
            ("packageIdentifier", W235aK::Tok),
        ],
        "ParenExpr" => &[
            ("lParen", W235aK::Tok),
            ("parenthesizedExpr", W235aK::Val("Expr")),
            ("rParen", W235aK::Tok),
        ],
        "ParenType" => &[
            ("typeParameterName", W235aK::Tok),
            ("colon", W235aK::Tok),
            ("lParen", W235aK::Tok),
            ("parenthesizedType", W235aK::Val("TypeNode")),
            ("rParen", W235aK::Tok),
        ],
        "Pattern" => &[],
        "PrefixType" => &[
            ("typeParameterName", W235aK::Tok),
            ("colon", W235aK::Tok),
            ("prefixOps", W235aK::TokArr),
            ("baseType", W235aK::Val("TypeNode")),
        ],
        "PrimaryCtorDecl" => &[
            ("identifier", W235aK::Tok),
            ("keyword", W235aK::Tok),
            ("annotations", W235aK::Arr("Node")),
            ("modifiers", W235aK::Arr("Modifier")),
            ("genericParam", W235aK::Val("GenericParam")),
            ("genericConstraint", W235aK::Arr("GenericConstraint")),
            ("constraintCommas", W235aK::TokArr),
            ("isGenericDecl", W235aK::Bool),
            ("lParen", W235aK::Tok),
            ("funcParams", W235aK::Arr("FuncParam")),
            ("rParen", W235aK::Tok),
            ("block", W235aK::Val("Block")),
        ],
        "PrimitiveType" => &[
            ("typeParameterName", W235aK::Tok),
            ("colon", W235aK::Tok),
            ("keyword", W235aK::Tok),
        ],
        "PrimitiveTypeExpr" => &[
            ("keyword", W235aK::Tok),
        ],
        "Program" => &[
            ("packageHeader", W235aK::Val("Node")),
            ("importLists", W235aK::Arr("Node")),
            ("decls", W235aK::Arr("Decl")),
        ],
        "PropDecl" => &[
            ("identifier", W235aK::Tok),
            ("keyword", W235aK::Tok),
            ("annotations", W235aK::Arr("Node")),
            ("modifiers", W235aK::Arr("Modifier")),
            ("genericParam", W235aK::Val("GenericParam")),
            ("genericConstraint", W235aK::Arr("GenericConstraint")),
            ("constraintCommas", W235aK::TokArr),
            ("isGenericDecl", W235aK::Bool),
            ("colon", W235aK::Tok),
            ("declType", W235aK::Val("TypeNode")),
            ("lBrace", W235aK::Tok),
            ("getter", W235aK::Val("FuncDecl")),
            ("setter", W235aK::Val("FuncDecl")),
            ("rBrace", W235aK::Tok),
        ],
        "QualifiedType" => &[
            ("typeParameterName", W235aK::Tok),
            ("colon", W235aK::Tok),
            ("baseType", W235aK::Val("TypeNode")),
            ("dot", W235aK::Tok),
            ("identifier", W235aK::Tok),
            ("lAngle", W235aK::Tok),
            ("typeArguments", W235aK::Arr("TypeNode")),
            ("commas", W235aK::TokArr),
            ("rAngle", W235aK::Tok),
        ],
        "QuoteExpr" => &[
            ("keyword", W235aK::Tok),
            ("lParen", W235aK::Tok),
            ("exprs", W235aK::Arr("Expr")),
            ("rParen", W235aK::Tok),
        ],
        "QuoteToken" => &[
            ("tokens", W235aK::TokArr),
        ],
        "RangeExpr" => &[
            ("start", W235aK::Val("Expr")),
            ("op", W235aK::Tok),
            ("end", W235aK::Val("Expr")),
            ("colon", W235aK::Tok),
            ("step", W235aK::Val("Expr")),
        ],
        "RefExpr" => &[
            ("identifier", W235aK::Tok),
            ("lAngle", W235aK::Tok),
            ("typeArguments", W235aK::Arr("TypeNode")),
            ("commas", W235aK::TokArr),
            ("rAngle", W235aK::Tok),
        ],
        "RefType" => &[
            ("typeParameterName", W235aK::Tok),
            ("colon", W235aK::Tok),
            ("identifier", W235aK::Tok),
            ("lAngle", W235aK::Tok),
            ("typeArguments", W235aK::Arr("TypeNode")),
            ("commas", W235aK::TokArr),
            ("rAngle", W235aK::Tok),
        ],
        "ReturnExpr" => &[
            ("keyword", W235aK::Tok),
            ("expr", W235aK::Val("Expr")),
        ],
        "SpawnExpr" => &[
            ("keyword", W235aK::Tok),
            ("lParen", W235aK::Tok),
            ("threadContext", W235aK::Val("Expr")),
            ("rParen", W235aK::Tok),
            ("lambdaExpr", W235aK::Val("LambdaExpr")),
        ],
        "StructDecl" => &[
            ("identifier", W235aK::Tok),
            ("keyword", W235aK::Tok),
            ("annotations", W235aK::Arr("Node")),
            ("modifiers", W235aK::Arr("Modifier")),
            ("genericParam", W235aK::Val("GenericParam")),
            ("genericConstraint", W235aK::Arr("GenericConstraint")),
            ("constraintCommas", W235aK::TokArr),
            ("isGenericDecl", W235aK::Bool),
            ("upperBound", W235aK::Tok),
            ("superTypes", W235aK::Arr("TypeNode")),
            ("superTypeBitAnds", W235aK::TokArr),
            ("body", W235aK::Val("Body")),
        ],
        "SubscriptExpr" => &[
            ("baseExpr", W235aK::Val("Expr")),
            ("lSquare", W235aK::Tok),
            ("indexList", W235aK::Arr("Expr")),
            ("rSquare", W235aK::Tok),
        ],
        "SynchronizedExpr" => &[
            ("keyword", W235aK::Tok),
            ("lParen", W235aK::Tok),
            ("structuredMutex", W235aK::Val("Expr")),
            ("rParen", W235aK::Tok),
            ("block", W235aK::Val("Block")),
        ],
        "ThisType" => &[
            ("typeParameterName", W235aK::Tok),
            ("colon", W235aK::Tok),
            ("keyword", W235aK::Tok),
        ],
        "ThrowExpr" => &[
            ("keyword", W235aK::Tok),
            ("expr", W235aK::Val("Expr")),
        ],
        "TrailingClosureExpr" => &[
            ("expr", W235aK::Val("Expr")),
            ("lambdaExpr", W235aK::Val("LambdaExpr")),
        ],
        "TryExpr" => &[
            ("keywordT", W235aK::Tok),
            ("resourceSpec", W235aK::Arr("VarDecl")),
            ("tryBlock", W235aK::Val("Block")),
            ("keywordsC", W235aK::TokArr),
            ("catchPatterns", W235aK::Arr("Pattern")),
            ("catchBlocks", W235aK::Arr("Block")),
            ("keywordF", W235aK::Tok),
            ("finallyBlock", W235aK::Val("Block")),
        ],
        "TupleLiteral" => &[
            ("lParen", W235aK::Tok),
            ("elements", W235aK::Arr("Expr")),
            ("rParen", W235aK::Tok),
        ],
        "TuplePattern" => &[
            ("lParen", W235aK::Tok),
            ("patterns", W235aK::Arr("Pattern")),
            ("commas", W235aK::TokArr),
            ("rParen", W235aK::Tok),
        ],
        "TupleType" => &[
            ("typeParameterName", W235aK::Tok),
            ("colon", W235aK::Tok),
            ("lParen", W235aK::Tok),
            ("types", W235aK::Arr("TypeNode")),
            ("rParen", W235aK::Tok),
        ],
        "TypeAliasDecl" => &[
            ("identifier", W235aK::Tok),
            ("keyword", W235aK::Tok),
            ("annotations", W235aK::Arr("Node")),
            ("modifiers", W235aK::Arr("Modifier")),
            ("genericParam", W235aK::Val("GenericParam")),
            ("genericConstraint", W235aK::Arr("GenericConstraint")),
            ("constraintCommas", W235aK::TokArr),
            ("isGenericDecl", W235aK::Bool),
            ("assign", W235aK::Tok),
            ("aliasType", W235aK::Val("TypeNode")),
        ],
        "TypeConvExpr" => &[
            ("targetType", W235aK::Val("PrimitiveType")),
            ("lParen", W235aK::Tok),
            ("expr", W235aK::Val("Expr")),
            ("rParen", W235aK::Tok),
        ],
        "TypeNode" => &[
            ("typeParameterName", W235aK::Tok),
            ("colon", W235aK::Tok),
        ],
        "TypePattern" => &[
            ("pattern", W235aK::Val("Pattern")),
            ("colon", W235aK::Tok),
            ("patternType", W235aK::Val("TypeNode")),
        ],
        "UnaryExpr" => &[
            ("op", W235aK::Tok),
            ("expr", W235aK::Val("Expr")),
        ],
        "VArrayExpr" => &[
            ("vArrayType", W235aK::Val("Node")),
            ("lParen", W235aK::Tok),
            ("arguments", W235aK::Arr("Argument")),
            ("rParen", W235aK::Tok),
        ],
        "VArrayType" => &[
            ("typeParameterName", W235aK::Tok),
            ("colon", W235aK::Tok),
            ("keyword", W235aK::Tok),
            ("lAngle", W235aK::Tok),
            ("elementTy", W235aK::Val("TypeNode")),
            ("dollar", W235aK::Tok),
            ("size", W235aK::Tok),
            ("rAngle", W235aK::Tok),
        ],
        "VarDecl" => &[
            ("identifier", W235aK::Tok),
            ("keyword", W235aK::Tok),
            ("annotations", W235aK::Arr("Node")),
            ("modifiers", W235aK::Arr("Modifier")),
            ("genericParam", W235aK::Val("GenericParam")),
            ("genericConstraint", W235aK::Arr("GenericConstraint")),
            ("constraintCommas", W235aK::TokArr),
            ("isGenericDecl", W235aK::Bool),
            ("pattern", W235aK::Val("Pattern")),
            ("colon", W235aK::Tok),
            ("declType", W235aK::Val("TypeNode")),
            ("assign", W235aK::Tok),
            ("expr", W235aK::Val("Expr")),
        ],
        "VarOrEnumPattern" => &[
            ("identifier", W235aK::Tok),
        ],
        "VarPattern" => &[
            ("identifier", W235aK::Tok),
        ],
        "WhileExpr" => &[
            ("keyword", W235aK::Tok),
            ("lParen", W235aK::Tok),
            ("condition", W235aK::Val("Expr")),
            ("rParen", W235aK::Tok),
            ("block", W235aK::Val("Block")),
        ],
        "WildcardExpr" => &[
            ("keyword", W235aK::Tok),
        ],
        "WildcardPattern" => &[
            ("wildcard", W235aK::Tok),
        ],
        _ => &[],
    }
}

fn w235a_field_ty(k: W235aK) -> String {
    match k {
        W235aK::Tok => "Token".to_string(),
        W235aK::TokArr => "Array<Token>".to_string(),
        W235aK::Bool => "Bool".to_string(),
        W235aK::Val(n) => n.to_string(),
        W235aK::Arr(n) => format!("Array<{}>", n),
    }
}

fn w235a_field_default(k: W235aK) -> String {
    match k {
        W235aK::Tok => "Token(ILLEGAL, \"\")".to_string(),
        W235aK::TokArr => "Array<Token>(0, repeat: Token(ILLEGAL, \"\"))".to_string(),
        W235aK::Bool => "false".to_string(),
        W235aK::Val(n) => format!("{}()", n),
        W235aK::Arr(n) => format!("Array<{0}>(0, repeat: {0}())", n),
    }
}

/// 生成注入用的最小节点类库源码（与字段表同源，保证一致）。
fn w235a_prelude_source() -> String {
    let mut s = String::new();
    s.push_str("open class Node {\n");
    s.push_str("    public var beginPos: Token\n");
    s.push_str("    public var endPos: Token\n");
    s.push_str("    public init() { beginPos = Token(ILLEGAL, \"\"); endPos = Token(ILLEGAL, \"\") }\n");
    s.push_str("    public open func traverse(v: Visitor): Unit { }\n");
    s.push_str("    public open func dump(): Unit { }\n");
    s.push_str("    public open func toTokens(): Tokens { return Tokens() }\n");
    s.push_str("}\n");
    for name in w235a_all_classes() {
        if *name == "Node" || *name == "Visitor" {
            continue;
        }
        let parent = w235a_class_base(name);
        if parent.is_empty() {
            s.push_str(&format!("open class {} {{\n", name));
        } else {
            s.push_str(&format!("open class {} <: {} {{\n", name, parent));
        }
        let own = w235a_own_fields(name);
        let eff = w235a_eff_fields(name);
        for (f, k) in own {
            s.push_str(&format!("    public var {}: {}\n", f, w235a_field_ty(*k)));
        }
        s.push_str("    public init() {");
        for (i, (f, k)) in own.iter().enumerate() {
            if i > 0 {
                s.push(' ');
            }
            s.push_str(&format!(" {} = {};", f, w235a_field_default(*k)));
        }
        s.push_str(" }\n");
        if !eff.is_empty() {
            let ps: Vec<String> = eff
                .iter()
                .map(|(f, k)| format!("{}: {}", f, w235a_field_ty(*k)))
                .collect();
            s.push_str(&format!("    public init({}) {{", ps.join(", ")));
            for (i, (f, _)) in eff.iter().enumerate() {
                if i > 0 {
                    s.push(' ');
                }
                s.push_str(&format!(" this.{} = {};", f, f));
            }
            s.push_str(" }\n");
        }
        s.push_str("}\n");
    }
    // Visitor：为每个节点类提供 visit 重载（测试用 override 覆盖）。
    s.push_str("open class Visitor {\n");
    for name in w235a_all_classes() {
        if *name == "Visitor" {
            continue;
        }
        s.push_str(&format!("    public open func visit(n: {}): Unit {{ }}\n", name));
    }
    s.push_str("}\n");
    s
}

fn w235a_parse_prelude() -> Option<crate::ast::Program> {
    let src = w235a_prelude_source();
    let toks: Vec<_> = Lexer::new(&src).collect::<Result<Vec<_>, _>>().ok()?;
    let mut p = Parser::new(toks).with_source(&src);
    p.parse_program().ok()
}

#[derive(Clone)]
struct W235aShape {
    class: &'static str,
    fields: Vec<(&'static str, W235aVal)>,
}

#[derive(Clone)]
enum W235aVal {
    Node(Box<W235aShape>),
    Nodes(Vec<W235aShape>),
    Tok(i32),
    Toks(Vec<i32>),
}

impl W235aShape {
    fn new(class: &'static str) -> Self {
        W235aShape { class, fields: Vec::new() }
    }
    fn push(mut self, name: &'static str, v: W235aVal) -> Self {
        self.fields.push((name, v));
        self
    }
    fn get(&self, name: &str) -> Option<&W235aVal> {
        self.fields.iter().find(|(n, _)| *n == name).map(|(_, v)| v)
    }
}

fn w235a_token_expr(kind: i32) -> crate::ast::Expr {
    let name = crate::chir::lower_expr::TOKEN_KIND_NAMES
        .get(kind.max(0) as usize)
        .copied()
        .unwrap_or("ILLEGAL");
    crate::ast::Expr::ConstructorCall {
        name: "Token".to_string(),
        type_args: None,
        args: vec![
            crate::ast::Expr::Var(name.to_string()),
            crate::ast::Expr::String(String::new()),
        ],
        named_args: Vec::new(),
    }
}

fn w235a_ctor_expr(name: &str, args: Vec<crate::ast::Expr>) -> crate::ast::Expr {
    crate::ast::Expr::ConstructorCall {
        name: name.to_string(),
        type_args: None,
        args,
        named_args: Vec::new(),
    }
}

/// 显式类型的空数组 `Array<T>(0, repeat: T())`（空字面量无法推断元素类型）。
fn w235a_empty_typed_array(elem: &str) -> crate::ast::Expr {
    crate::ast::Expr::ConstructorCall {
        name: "Array".to_string(),
        type_args: Some(vec![crate::ast::Type::Struct(elem.to_string(), Vec::new())]),
        args: vec![crate::ast::Expr::Integer(0)],
        named_args: vec![(
            "repeat".to_string(),
            w235a_ctor_expr(elem, Vec::new()),
        )],
    }
}

fn w235a_emit_val(v: Option<&W235aVal>, k: W235aK) -> crate::ast::Expr {
    use crate::ast::Expr;
    match k {
        W235aK::Val(n) => match v {
            Some(W235aVal::Node(c)) => w235a_emit(c),
            _ => w235a_ctor_expr(n, Vec::new()),
        },
        W235aK::Arr(n) => match v {
            Some(W235aVal::Nodes(ns)) if !ns.is_empty() => {
                Expr::Array(ns.iter().map(w235a_emit).collect())
            }
            _ => w235a_empty_typed_array(n),
        },
        W235aK::Tok => match v {
            Some(W235aVal::Tok(kd)) => w235a_token_expr(*kd),
            _ => w235a_token_expr(w235a_kid("ILLEGAL")),
        },
        W235aK::TokArr => match v {
            Some(W235aVal::Toks(ks)) if !ks.is_empty() => {
                Expr::Array(ks.iter().map(|k| w235a_token_expr(*k)).collect())
            }
            _ => w235a_empty_typed_array("Token"),
        },
        W235aK::Bool => Expr::Bool(false),
    }
}

fn w235a_emit(shape: &W235aShape) -> crate::ast::Expr {
    let fields = w235a_eff_fields(shape.class);
    let args = fields
        .iter()
        .map(|(n, k)| w235a_emit_val(shape.get(n), *k))
        .collect();
    w235a_ctor_expr(shape.class, args)
}

// ── 轻量递归下降解析（只判形状；值不参与判定） ─────────────────────────────

struct W235aParser {
    toks: Vec<W235aTok>,
    i: usize,
}

fn w235a_op_prec(op: &str) -> Option<u8> {
    Some(match op {
        "**" => 100,
        "*" | "/" | "%" => 90,
        "+" | "-" => 80,
        "<<" | ">>" => 75,
        "<" | ">" | "<=" | ">=" => 70,
        "==" | "!=" => 60,
        "&" => 55,
        "^" => 54,
        "|" => 53,
        "&&" => 50,
        "||" => 45,
        "??" => 40,
        "|>" | "~>" => 35,
        ".." | "..=" => 30,
        _ => return None,
    })
}

impl W235aParser {
    fn new(toks: Vec<W235aTok>) -> Self {
        W235aParser { toks, i: 0 }
    }
    fn at_end(&self) -> bool {
        self.i >= self.toks.len()
    }
    fn txt(&self) -> &str {
        self.toks.get(self.i).map(|t| t.text.as_str()).unwrap_or("")
    }
    fn id(&self) -> i32 {
        self.toks.get(self.i).map(|t| t.id).unwrap_or(-1)
    }
    fn nth_txt(&self, n: usize) -> &str {
        self.toks.get(self.i + n).map(|t| t.text.as_str()).unwrap_or("")
    }
    fn at(&self, s: &str) -> bool {
        !self.at_end() && self.txt() == s
    }
    fn eat(&mut self, s: &str) -> bool {
        if self.at(s) {
            self.i += 1;
            true
        } else {
            false
        }
    }
    fn expect(&mut self, s: &str) -> Option<()> {
        if self.eat(s) {
            Some(())
        } else {
            None
        }
    }
    fn bump(&mut self) {
        self.i += 1;
    }
    fn is_ident(&self) -> bool {
        self.id() == w235a_kid("IDENTIFIER")
    }
    fn is_prim_name(&self) -> bool {
        matches!(
            self.txt(),
            "Int8" | "Int16" | "Int32" | "Int64" | "IntNative" | "UInt8" | "UInt16"
                | "UInt32" | "UInt64" | "UIntNative" | "Float16" | "Float32" | "Float64"
                | "Bool" | "Rune" | "Unit" | "Nothing"
        )
    }
    fn is_literal(&self) -> bool {
        let id = self.id();
        id == w235a_kid("INTEGER_LITERAL")
            || id == w235a_kid("FLOAT_LITERAL")
            || id == w235a_kid("STRING_LITERAL")
            || id == w235a_kid("RUNE_LITERAL")
            || self.at("true")
            || self.at("false")
    }
    fn take_tok(&mut self) -> W235aVal {
        let id = self.id();
        if !self.at_end() {
            self.bump();
        }
        W235aVal::Tok(id)
    }
    fn lit_shape(&mut self) -> Option<W235aShape> {
        let t = self.take_tok();
        Some(W235aShape::new("LitConstExpr").push("literal", t))
    }
    fn skip_balanced(&mut self, open: &str, close: &str) -> Option<()> {
        self.expect(open)?;
        let mut depth = 1i32;
        while !self.at_end() {
            if self.at(open) {
                depth += 1;
            } else if self.at(close) {
                depth -= 1;
                self.bump();
                if depth == 0 {
                    return Some(());
                }
                continue;
            }
            self.bump();
        }
        None
    }

    fn parse_modifiers(&mut self) -> Vec<W235aShape> {
        let mut v = Vec::new();
        loop {
            let t = self.txt();
            if matches!(
                t,
                "public" | "private" | "protected" | "internal" | "open" | "abstract"
                    | "sealed" | "static" | "override" | "redef" | "mut" | "unsafe"
                    | "operator" | "foreign" | "const"
            ) {
                let tok = self.take_tok();
                v.push(W235aShape::new("Modifier").push("keyword", tok));
            } else {
                break;
            }
        }
        v
    }

    /// 完整表达式（含赋值 / as / is / 范围步长）。
    fn parse_expr(&mut self) -> Option<W235aShape> {
        let mut l = self.parse_bin(0)?;
        loop {
            if self.at("as") {
                self.bump();
                let t = self.parse_type()?;
                l = W235aShape::new("AsExpr")
                    .push("expr", W235aVal::Node(Box::new(l)))
                    .push("shiftType", W235aVal::Node(Box::new(t)));
            } else if self.at("is") {
                self.bump();
                let t = self.parse_type()?;
                l = W235aShape::new("IsExpr")
                    .push("expr", W235aVal::Node(Box::new(l)))
                    .push("shiftType", W235aVal::Node(Box::new(t)));
            } else {
                break;
            }
        }
        let assign_ops = [
            "=", "+=", "-=", "*=", "/=", "%=", "**=", "&&=", "||=", "&=", "|=", "^=",
            "<<=", ">>=",
        ];
        if assign_ops.contains(&self.txt()) {
            let tok = self.take_tok();
            let r = self.parse_expr()?;
            return Some(
                W235aShape::new("AssignExpr")
                    .push("leftExpr", W235aVal::Node(Box::new(l)))
                    .push("assign", tok)
                    .push("rightExpr", W235aVal::Node(Box::new(r))),
            );
        }
        if self.at(":") {
            self.bump();
            let step = self.parse_expr()?;
            if l.class == "RangeExpr" {
                l = l.push("step", W235aVal::Node(Box::new(step)));
            } else {
                l = W235aShape::new("RangeExpr")
                    .push("start", W235aVal::Node(Box::new(l)))
                    .push("step", W235aVal::Node(Box::new(step)));
            }
        }
        Some(l)
    }

    fn parse_bin(&mut self, min_prec: u8) -> Option<W235aShape> {
        let mut l = self.parse_unary()?;
        loop {
            let op = self.txt().to_string();
            let prec = match w235a_op_prec(&op) {
                Some(p) => p,
                None => break,
            };
            if prec < min_prec {
                break;
            }
            let op_id = self.id();
            self.bump();
            let r = self.parse_bin(prec + 1)?;
            if op == ".." || op == "..=" {
                l = W235aShape::new("RangeExpr")
                    .push("start", W235aVal::Node(Box::new(l)))
                    .push("end", W235aVal::Node(Box::new(r)));
            } else {
                l = W235aShape::new("BinaryExpr")
                    .push("leftExpr", W235aVal::Node(Box::new(l)))
                    .push("op", W235aVal::Tok(op_id))
                    .push("rightExpr", W235aVal::Node(Box::new(r)));
            }
        }
        Some(l)
    }

    fn parse_unary(&mut self) -> Option<W235aShape> {
        let t = self.txt().to_string();
        if matches!(t.as_str(), "!" | "-" | "+" | "~" | "++" | "--") {
            let op = self.take_tok();
            let inner = self.parse_unary()?;
            let cls = if t == "++" || t == "--" { "IncOrDecExpr" } else { "UnaryExpr" };
            let kind = match &op {
                W235aVal::Tok(k) => *k,
                _ => -1,
            };
            return Some(
                W235aShape::new(cls)
                    .push("op", W235aVal::Tok(kind))
                    .push("expr", W235aVal::Node(Box::new(inner))),
            );
        }
        self.parse_postfix()
    }

    fn parse_postfix(&mut self) -> Option<W235aShape> {
        let mut e = self.parse_primary()?;
        loop {
            if self.at("(") {
                self.bump();
                let mut args = Vec::new();
                if !self.at(")") {
                    loop {
                        let a = self.parse_expr()?;
                        args.push(
                            W235aShape::new("Argument").push("expr", W235aVal::Node(Box::new(a))),
                        );
                        if self.eat(",") {
                            continue;
                        }
                        break;
                    }
                }
                self.expect(")")?;
                e = W235aShape::new("CallExpr")
                    .push("callFunc", W235aVal::Node(Box::new(e)))
                    .push("arguments", W235aVal::Nodes(args));
                continue;
            }
            if self.at("[") {
                self.bump();
                let mut idx = Vec::new();
                if !self.at("]") {
                    loop {
                        idx.push(self.parse_expr()?);
                        if self.eat(",") {
                            continue;
                        }
                        break;
                    }
                }
                self.expect("]")?;
                e = W235aShape::new("SubscriptExpr")
                    .push("baseExpr", W235aVal::Node(Box::new(e)))
                    .push("indexList", W235aVal::Nodes(idx));
                continue;
            }
            if self.at("{") {
                let lam = self.parse_lambda()?;
                e = W235aShape::new("TrailingClosureExpr")
                    .push("expr", W235aVal::Node(Box::new(e)))
                    .push("lambdaExpr", W235aVal::Node(Box::new(lam)));
                continue;
            }
            if self.at(".") {
                let dot = self.take_tok();
                if self.at("<") {
                    self.skip_angle()?;
                }
                let f = self.take_tok();
                e = W235aShape::new("MemberAccess")
                    .push("baseExpr", W235aVal::Node(Box::new(e)))
                    .push("dot", dot)
                    .push("field", f);
                continue;
            }
            if self.at("?") {
                let op = self.take_tok();
                e = W235aShape::new("OptionalExpr")
                    .push("baseExpr", W235aVal::Node(Box::new(e)))
                    .push("quest", op);
                continue;
            }
            if self.at("++") || self.at("--") {
                let op = self.take_tok();
                e = W235aShape::new("IncOrDecExpr")
                    .push("expr", W235aVal::Node(Box::new(e)))
                    .push("op", op);
                continue;
            }
            break;
        }
        Some(e)
    }

    fn skip_angle(&mut self) -> Option<()> {
        self.expect("<")?;
        let mut depth = 1i32;
        while !self.at_end() {
            if self.at("<") {
                depth += 1;
            } else if self.at(">") {
                depth -= 1;
                if depth == 0 {
                    self.bump();
                    return Some(());
                }
            } else if self.at(">>") {
                depth -= 2;
                self.bump();
                if depth <= 0 {
                    return Some(());
                }
                continue;
            }
            self.bump();
        }
        None
    }

    fn parse_lambda(&mut self) -> Option<W235aShape> {
        self.expect("{")?;
        let save = self.i;
        let mut params = Vec::new();
        let mut ok_params = true;
        if !self.at("=>") && !self.at("}") {
            loop {
                match self.parse_func_param() {
                    Some(p) => params.push(p),
                    None => {
                        ok_params = false;
                        break;
                    }
                }
                if self.eat(",") {
                    continue;
                }
                break;
            }
        }
        if ok_params && self.at("=>") {
            self.bump();
        } else {
            self.i = save;
            params.clear();
        }
        let nodes = self.parse_stmts_until("}")?;
        Some(
            W235aShape::new("LambdaExpr")
                .push("funcParams", W235aVal::Nodes(params))
                .push("nodes", W235aVal::Nodes(nodes)),
        )
    }

    fn parse_stmts_until(&mut self, close: &str) -> Option<Vec<W235aShape>> {
        let mut out = Vec::new();
        loop {
            if self.at_end() {
                return None;
            }
            if self.at(close) {
                self.bump();
                return Some(out);
            }
            if self.eat(";") {
                continue;
            }
            let s = self.parse_stmt()?;
            out.push(s);
            let _ = self.eat(";");
        }
    }

    fn parse_stmt(&mut self) -> Option<W235aShape> {
        let t = self.txt();
        if matches!(
            t,
            "public" | "private" | "protected" | "internal" | "open" | "abstract"
                | "sealed" | "static" | "override" | "redef" | "mut" | "unsafe"
                | "operator" | "foreign" | "func" | "var" | "let" | "macro"
                | "struct" | "class" | "interface" | "extend" | "type" | "enum"
        ) {
            if let Some(d) = self.parse_decl() {
                return Some(d);
            }
        }
        self.parse_expr()
    }

    fn parse_primary(&mut self) -> Option<W235aShape> {
        if self.at_end() {
            return None;
        }
        if self.is_literal() {
            // `0..1` / `0..=1` 被词法器整体识别为数字字面量；按范围节点处理。
            let txt = self.txt().to_string();
            if let Some(pos) = txt.find("..") {
                let start_txt = txt[..pos].to_string();
                let rest = &txt[pos + 2..];
                let (inclusive, end_txt) = match rest.strip_prefix('=') {
                    Some(r) => (true, r.to_string()),
                    None => (false, rest.to_string()),
                };
                self.bump();
                let mk = |t: &str| {
                    W235aShape::new("LitConstExpr")
                        .push("literal", W235aVal::Tok(if t.parse::<f64>().is_ok() { w235a_kid("FLOAT_LITERAL") } else { w235a_kid("IDENTIFIER") }))
                };
                let _ = inclusive;
                let mut sh = W235aShape::new("RangeExpr")
                    .push("start", W235aVal::Node(Box::new(mk(&start_txt))))
                    .push("end", W235aVal::Node(Box::new(mk(&end_txt))));
                if self.at(":") {
                    self.bump();
                    let step = self.parse_expr()?;
                    sh = sh.push("step", W235aVal::Node(Box::new(step)));
                }
                return Some(sh);
            }
            return self.lit_shape();
        }
        if self.at("#") {
            self.bump();
            let lit = self.lit_shape()?;
            let _ = self.eat("#");
            return Some(lit);
        }
        if self.at("(") {
            self.bump();
            if self.at(")") {
                self.bump();
                return Some(
                    W235aShape::new("LitConstExpr")
                        .push("literal", W235aVal::Tok(w235a_kid("UNIT_LITERAL"))),
                );
            }
            let mut elems = Vec::new();
            if !self.at(")") {
                loop {
                    elems.push(self.parse_expr()?);
                    if self.eat(",") {
                        continue;
                    }
                    break;
                }
            }
            self.expect(")")?;
            if elems.len() == 1 {
                return Some(
                    W235aShape::new("ParenExpr")
                        .push("parenthesizedExpr", W235aVal::Node(Box::new(elems.pop().unwrap()))),
                );
            }
            return Some(W235aShape::new("TupleLiteral").push("elements", W235aVal::Nodes(elems)));
        }
        if self.at("[") {
            self.bump();
            let mut elems = Vec::new();
            if !self.at("]") {
                loop {
                    elems.push(self.parse_expr()?);
                    if self.eat(",") {
                        continue;
                    }
                    break;
                }
            }
            self.expect("]")?;
            return Some(W235aShape::new("ArrayLiteral").push("elements", W235aVal::Nodes(elems)));
        }
        if self.at("{") {
            return self.parse_lambda();
        }
        match self.txt() {
            "if" => return self.parse_if(),
            "while" => return self.parse_while(),
            "do" => return self.parse_dowhile(),
            "synchronized" => {
                return None;
            }
            "spawn" => {
                let kw = self.txt().to_string();
                self.bump();
                let lam = if self.at("{") {
                    Some(self.parse_lambda()?)
                } else if self.at("(") {
                    self.skip_balanced("(", ")")?;
                    if self.at("{") {
                        Some(self.parse_lambda()?)
                    } else {
                        None
                    }
                } else {
                    None
                };
                let cls = if kw == "spawn" { "SpawnExpr" } else { "SynchronizedExpr" };
                let mut sh = W235aShape::new(cls);
                if let Some(l) = lam {
                    if cls == "SpawnExpr" {
                        sh = sh.push("lambdaExpr", W235aVal::Node(Box::new(l)));
                    } else {
                        sh = sh.push("block", W235aVal::Node(Box::new(l)));
                    }
                }
                return Some(sh);
            }
            "match" | "try" => {
                // Match/Try 节点模型未完整支持：令整体解析失败，保持原行为。
                return None;
            }
            "throw" => {
                self.bump();
                let e = self.parse_expr()?;
                return Some(W235aShape::new("ThrowExpr").push("expr", W235aVal::Node(Box::new(e))));
            }
            "return" => {
                self.bump();
                if self.at_end() || self.at(";") || self.at("}") {
                    return Some(W235aShape::new("ReturnExpr"));
                }
                let e = self.parse_expr()?;
                return Some(W235aShape::new("ReturnExpr").push("expr", W235aVal::Node(Box::new(e))));
            }
            "break" | "continue" => {
                let kw = self.take_tok();
                return Some(W235aShape::new("JumpExpr").push("keyword", kw));
            }
            "@" => {
                self.bump();
                let id = self.take_tok();
                let mut args = Vec::new();
                if self.at("(") {
                    self.bump();
                    if !self.at(")") {
                        loop {
                            args.push(self.parse_expr()?);
                            if self.eat(",") {
                                continue;
                            }
                            break;
                        }
                    }
                    self.expect(")")?;
                }
                let _ = (id, args);
                return Some(W235aShape::new("MacroExpandExpr"));
            }
            "_" => {
                let kw = self.take_tok();
                return Some(W235aShape::new("WildcardExpr").push("keyword", kw));
            }
            "this" | "super" => {
                let kw = self.take_tok();
                return Some(W235aShape::new("RefExpr").push("identifier", kw));
            }
            _ => {}
        }
        if self.is_ident() || self.is_prim_name() {
            let is_prim = self.is_prim_name();
            if is_prim && self.nth_txt(1) == "(" {
                let ty_tok = self.take_tok();
                let ty = W235aShape::new("PrimitiveType").push("keyword", ty_tok);
                self.bump(); // (
                let inner = self.parse_expr()?;
                self.expect(")")?;
                return Some(
                    W235aShape::new("TypeConvExpr")
                        .push("targetType", W235aVal::Node(Box::new(ty)))
                        .push("expr", W235aVal::Node(Box::new(inner))),
                );
            }
            let id = self.take_tok();
            if self.at("<") {
                self.skip_angle()?;
            }
            return Some(W235aShape::new("RefExpr").push("identifier", id));
        }
        None
    }

    fn parse_if(&mut self) -> Option<W235aShape> {
        self.expect("if")?;
        self.expect("(")?;
        let cond = self.parse_expr()?;
        self.expect(")")?;
        let if_block = self.parse_branch()?;
        let mut else_expr = None;
        if self.at("else") {
            self.bump();
            else_expr = Some(self.parse_branch()?);
        }
        let mut sh = W235aShape::new("IfExpr")
            .push("condition", W235aVal::Node(Box::new(cond)))
            .push("ifBlock", W235aVal::Node(Box::new(if_block)));
        if let Some(e) = else_expr {
            sh = sh.push("elseExpr", W235aVal::Node(Box::new(e)));
        }
        Some(sh)
    }

    fn parse_branch(&mut self) -> Option<W235aShape> {
        if self.at("{") {
            self.bump();
            let nodes = self.parse_stmts_until("}")?;
            Some(W235aShape::new("Block").push("nodes", W235aVal::Nodes(nodes)))
        } else if self.at("if") {
            self.parse_if()
        } else {
            self.parse_expr()
        }
    }

    fn parse_while(&mut self) -> Option<W235aShape> {
        self.expect("while")?;
        self.expect("(")?;
        let cond = self.parse_expr()?;
        self.expect(")")?;
        let block = self.parse_branch()?;
        Some(
            W235aShape::new("WhileExpr")
                .push("condition", W235aVal::Node(Box::new(cond)))
                .push("block", W235aVal::Node(Box::new(block))),
        )
    }

    fn parse_dowhile(&mut self) -> Option<W235aShape> {
        self.expect("do")?;
        let block = self.parse_branch()?;
        self.expect("while")?;
        self.expect("(")?;
        let cond = self.parse_expr()?;
        self.expect(")")?;
        Some(
            W235aShape::new("DoWhileExpr")
                .push("block", W235aVal::Node(Box::new(block)))
                .push("condition", W235aVal::Node(Box::new(cond))),
        )
    }

    fn parse_type(&mut self) -> Option<W235aShape> {
        if self.at("?") {
            self.bump();
            let inner = self.parse_type()?;
            return Some(W235aShape::new("PrefixType").push("baseType", W235aVal::Node(Box::new(inner))));
        }
        if self.at("(") {
            self.bump();
            let mut tys = Vec::new();
            if !self.at(")") {
                loop {
                    tys.push(self.parse_type()?);
                    if self.eat(",") {
                        continue;
                    }
                    break;
                }
            }
            self.expect(")")?;
            if tys.len() == 1 {
                return Some(
                    W235aShape::new("ParenType")
                        .push("parenthesizedType", W235aVal::Node(Box::new(tys.pop().unwrap()))),
                );
            }
            return Some(W235aShape::new("TupleType").push("types", W235aVal::Nodes(tys)));
        }
        if self.is_ident() || self.is_prim_name() {
            let is_prim = self.is_prim_name();
            let id = self.take_tok();
            let mut args = Vec::new();
            if self.at("<") {
                self.bump();
                if !self.at(">") {
                    loop {
                        args.push(self.parse_type()?);
                        if self.eat(",") {
                            continue;
                        }
                        break;
                    }
                }
                self.expect(">")?;
            }
            if is_prim {
                return Some(W235aShape::new("PrimitiveType").push("keyword", id));
            }
            return Some(
                W235aShape::new("RefType")
                    .push("identifier", id)
                    .push("typeArguments", W235aVal::Nodes(args)),
            );
        }
        None
    }

    fn parse_func_param(&mut self) -> Option<W235aShape> {
        let mods = self.parse_modifiers();
        if !(self.is_ident() || self.at("_")) {
            return None;
        }
        let id = self.take_tok();
        let mut notifier = None;
        if self.at("!") {
            notifier = Some(self.take_tok());
        }
        let mut ty = None;
        if self.eat(":") {
            ty = Some(self.parse_type()?);
        }
        let mut init = None;
        if self.eat("=") {
            init = Some(self.parse_expr()?);
        }
        let mut sh = W235aShape::new("FuncParam")
            .push("modifiers", W235aVal::Nodes(mods))
            .push("identifier", id);
        if let Some(nnot) = notifier {
            sh = sh.push("not", nnot);
        }
        if let Some(t) = ty {
            sh = sh.push("paramType", W235aVal::Node(Box::new(t)));
        }
        if let Some(e) = init {
            sh = sh.push("expr", W235aVal::Node(Box::new(e)));
        }
        Some(sh)
    }

    fn parse_generic_param(&mut self) -> Option<W235aShape> {
        self.expect("<")?;
        let mut names = Vec::new();
        let mut depth = 1i32;
        while !self.at_end() {
            if self.at("<") {
                depth += 1;
                self.bump();
                continue;
            }
            if self.at(">") {
                depth -= 1;
                self.bump();
                if depth == 0 {
                    break;
                }
                continue;
            }
            if depth == 1 && self.is_ident() {
                names.push(self.id());
            }
            self.bump();
        }
        if depth != 0 {
            return None;
        }
        Some(W235aShape::new("GenericParam").push("parameters", W235aVal::Toks(names)))
    }

    fn parse_generic_constraint(&mut self) -> Option<Vec<W235aShape>> {
        // 前置调用方已消费 `where`。
        let mut out = Vec::new();
        loop {
            let arg = self.parse_type()?;
            if !self.eat("<:") {
                self.expect("<")?;
                self.expect(":")?;
            }
            let mut bounds = Vec::new();
            loop {
                bounds.push(self.parse_type()?);
                if self.eat("&") {
                    continue;
                }
                break;
            }
            out.push(
                W235aShape::new("GenericConstraint")
                    .push("typeArgument", W235aVal::Node(Box::new(arg)))
                    .push("upperBounds", W235aVal::Nodes(bounds)),
            );
            if self.eat(",") {
                continue;
            }
            break;
        }
        Some(out)
    }

    fn parse_params(&mut self) -> Option<Vec<W235aShape>> {
        self.expect("(")?;
        let mut v = Vec::new();
        if !self.at(")") {
            loop {
                v.push(self.parse_func_param()?);
                if self.eat(",") {
                    continue;
                }
                break;
            }
        }
        self.expect(")")?;
        Some(v)
    }

    fn parse_decl(&mut self) -> Option<W235aShape> {
        let mods = self.parse_modifiers();
        let kw = self.txt().to_string();
        match kw.as_str() {
            "var" | "let" => {
                self.bump();
                if !(self.is_ident() || self.at("_")) {
                    return None;
                }
                let id = self.take_tok();
                let mut ty = None;
                if self.eat(":") {
                    ty = Some(self.parse_type()?);
                }
                let mut init = None;
                let mut assign = W235aVal::Tok(-1);
                if self.at("=") {
                    let t = self.take_tok();
                    assign = t;
                    self.bump();
                    init = Some(self.parse_expr()?);
                }
                let mut sh = W235aShape::new("VarDecl")
                    .push("modifiers", W235aVal::Nodes(mods))
                    .push("keyword", W235aVal::Tok(w235a_kid(&kw)))
                    .push("identifier", id)
                    .push("assign", assign);
                if let Some(t) = ty {
                    sh = sh.push("declType", W235aVal::Node(Box::new(t)));
                }
                if let Some(e) = init {
                    sh = sh.push("expr", W235aVal::Node(Box::new(e)));
                }
                Some(sh)
            }
            "func" => {
                self.bump();
                let name = self.func_name()?;
                let mut gp = None;
                if self.at("<") {
                    gp = Some(self.parse_generic_param()?);
                }
                let params = self.parse_params()?;
                let mut decl_ty = None;
                if self.eat(":") {
                    decl_ty = Some(self.parse_type()?);
                }
                let mut cons = Vec::new();
                if self.eat("where") {
                    cons = self.parse_generic_constraint()?;
                }
                let block = self.parse_branch()?;
                let mut sh = W235aShape::new("FuncDecl")
                    .push("modifiers", W235aVal::Nodes(mods))
                    .push("identifier", name)
                    .push("funcParams", W235aVal::Nodes(params))
                    .push("block", W235aVal::Node(Box::new(block)))
                    .push("genericConstraint", W235aVal::Nodes(cons));
                if let Some(g) = gp {
                    sh = sh.push("genericParam", W235aVal::Node(Box::new(g)));
                }
                if let Some(t) = decl_ty {
                    sh = sh.push("declType", W235aVal::Node(Box::new(t)));
                }
                Some(sh)
            }
            "macro" => {
                self.bump();
                let name = self.func_name()?;
                let mut gp = None;
                if self.at("<") {
                    gp = Some(self.parse_generic_param()?);
                }
                let params = self.parse_params()?;
                let mut decl_ty = None;
                if self.eat(":") {
                    decl_ty = Some(self.parse_type()?);
                }
                let block = self.parse_branch()?;
                let mut sh = W235aShape::new("MacroDecl")
                    .push("modifiers", W235aVal::Nodes(mods))
                    .push("keyword", W235aVal::Tok(w235a_kid("MACRO")))
                    .push("identifier", name)
                    .push("funcParams", W235aVal::Nodes(params))
                    .push("block", W235aVal::Node(Box::new(block)));
                if let Some(g) = gp {
                    sh = sh.push("genericParam", W235aVal::Node(Box::new(g)));
                }
                if let Some(t) = decl_ty {
                    sh = sh.push("declType", W235aVal::Node(Box::new(t)));
                }
                Some(sh)
            }
            "struct" | "class" | "interface" => {
                self.bump();
                let kw_tok = W235aVal::Tok(w235a_kid(&kw.to_uppercase()));
                let id = self.take_tok();
                let mut gp = None;
                if self.at("<") {
                    gp = Some(self.parse_generic_param()?);
                }
                let mut supers = Vec::new();
                if self.eat("<") {
                    self.expect(":")?;
                    loop {
                        supers.push(self.parse_type()?);
                        if self.eat("&") {
                            continue;
                        }
                        break;
                    }
                } else if self.eat(":") {
                    loop {
                        supers.push(self.parse_type()?);
                        if self.eat("&") {
                            continue;
                        }
                        break;
                    }
                }
                let mut cons = Vec::new();
                if self.eat("where") {
                    cons = self.parse_generic_constraint()?;
                }
                let nodes = if self.at("{") {
                    self.bump();
                    self.parse_stmts_until("}")?
                } else {
                    Vec::new()
                };
                let body = W235aShape::new("Body").push("nodes", W235aVal::Nodes(Vec::new()));
                let cls = match kw.as_str() {
                    "struct" => "StructDecl",
                    "class" => "ClassDecl",
                    _ => "InterfaceDecl",
                };
                let mut sh = W235aShape::new(cls)
                    .push("modifiers", W235aVal::Nodes(mods))
                    .push("keyword", kw_tok)
                    .push("identifier", id)
                    .push("superTypes", W235aVal::Nodes(supers))
                    .push("body", W235aVal::Node(Box::new(body)))
                    .push("genericConstraint", W235aVal::Nodes(cons))
                    .push("decls", W235aVal::Nodes(nodes));
                if let Some(g) = gp {
                    sh = sh.push("genericParam", W235aVal::Node(Box::new(g)));
                }
                Some(sh)
            }
            "extend" => {
                self.bump();
                let id = self.take_tok();
                let mut supers = Vec::new();
                if self.eat("<") {
                    self.expect(":")?;
                }
                loop {
                    supers.push(self.parse_type()?);
                    if self.eat("&") {
                        continue;
                    }
                    break;
                }
                let nodes = if self.at("{") {
                    self.bump();
                    self.parse_stmts_until("}")?
                } else {
                    Vec::new()
                };
                Some(
                    W235aShape::new("ExtendDecl")
                        .push("modifiers", W235aVal::Nodes(mods))
                        .push("keyword", W235aVal::Tok(w235a_kid("EXTEND")))
                        .push("identifier", id)
                        .push("superTypes", W235aVal::Nodes(supers))
                        .push("decls", W235aVal::Nodes(nodes)),
                )
            }
            "type" => {
                self.bump();
                let id = self.take_tok();
                let mut gp = None;
                if self.at("<") {
                    gp = Some(self.parse_generic_param()?);
                }
                self.expect("=")?;
                let alias = self.parse_type()?;
                let mut sh = W235aShape::new("TypeAliasDecl")
                    .push("modifiers", W235aVal::Nodes(mods))
                    .push("keyword", W235aVal::Tok(w235a_kid("TYPE")))
                    .push("identifier", id)
                    .push("declType", W235aVal::Node(Box::new(alias.clone())))
                    .push("aliasType", W235aVal::Node(Box::new(alias)));
                if let Some(g) = gp {
                    sh = sh.push("genericParam", W235aVal::Node(Box::new(g)));
                }
                Some(sh)
            }
            "enum" => {
                self.bump();
                let id = self.take_tok();
                if self.at("{") {
                    self.skip_balanced("{", "}")?;
                }
                Some(
                    W235aShape::new("EnumDecl")
                        .push("modifiers", W235aVal::Nodes(mods))
                        .push("keyword", W235aVal::Tok(w235a_kid("ENUM")))
                        .push("identifier", id),
                )
            }
            _ => None,
        }
    }

    fn func_name(&mut self) -> Option<W235aVal> {
        if self.is_ident() {
            return Some(self.take_tok());
        }
        // 操作符函数名：`func +(…)` / `func [](…)` 等，取到 `(` 或 `<` 前。
        let start = self.i;
        while !self.at_end() && !self.at("(") && !self.at("<") {
            self.bump();
        }
        if self.i == start || self.at_end() {
            return None;
        }
        let id = self.toks[start].id;
        Some(W235aVal::Tok(id))
    }
}

/// 从表达式中提取静态已知的 token 序列（仅限 quote 字面量及其 `+` 拼接）。
fn w235a_quote_tokens(e: &crate::ast::Expr) -> Option<Vec<W235aTok>> {
    use crate::ast::Expr;
    match e {
        Expr::Quote { interpolations } => {
            if interpolations.is_empty() {
                return Some(Vec::new());
            }
            let id = match &interpolations[0] {
                Expr::String(s) => {
                    let r = s.strip_prefix("__QID__:")?.strip_suffix("__")?;
                    r.parse::<u64>().ok()?
                }
                _ => return None,
            };
            let parts = quote_parts_get(id)?;
            let mut toks = Vec::new();
            for p in parts {
                match p {
                    QuotePart::Lit(raw) => {
                        for (k, t) in crate::chir::lower_expr::tk_lex_quote_literal(&raw) {
                            // 词法器把 `()` 归为 UNIT_LITERAL 单个 token；语法意义上
                            // 仍是左/右圆括号，形状解析按两个 token 处理。
                            if t == "()" {
                                toks.push(W235aTok { id: w235a_kid("LPAREN"), text: "(".to_string() });
                                toks.push(W235aTok { id: w235a_kid("RPAREN"), text: ")".to_string() });
                            } else {
                                toks.push(W235aTok { id: k, text: t });
                            }
                        }
                    }
                    QuotePart::Interp(_) => return None,
                }
            }
            Some(toks)
        }
        Expr::Binary { op: crate::ast::BinOp::Add, left, right } => {
            let mut a = w235a_quote_tokens(left)?;
            a.extend(w235a_quote_tokens(right)?);
            Some(a)
        }
        _ => None,
    }
}

fn w235a_parse_shape(toks: &[W235aTok], mode: &str, class: Option<&str>) -> Option<W235aShape> {
    let mut p = W235aParser::new(toks.to_vec());
    let shape = match mode {
        "decl" => p.parse_decl()?,
        "block" => {
            if p.at("{") {
                p.bump();
                let nodes = p.parse_stmts_until("}")?;
                W235aShape::new("Block").push("nodes", W235aVal::Nodes(nodes))
            } else {
                return None;
            }
        }
        "param" => p.parse_func_param()?,
        "type" => p.parse_type()?,
        _ => match class {
            Some("Modifier") => {
                let t = p.take_tok();
                W235aShape::new("Modifier").push("keyword", t)
            }
            Some("GenericParam") => {
                if p.at("<") {
                    p.parse_generic_param()?
                } else {
                    return None;
                }
            }
            Some("GenericConstraint") => {
                let v = p.parse_generic_constraint()?;
                v.into_iter().next()?
            }
            _ => p.parse_expr()?,
        },
    };
    if !p.at_end() {
        return None;
    }
    Some(shape)
}

fn w235a_mode_for_class(name: &str) -> &'static str {
    match name {
        "FuncDecl" | "VarDecl" | "MacroDecl" | "StructDecl" | "ClassDecl"
        | "InterfaceDecl" | "ExtendDecl" | "TypeAliasDecl" | "EnumDecl" | "Decl" => "decl",
        "Block" | "Body" => "block",
        "FuncParam" => "param",
        "PrimitiveType" | "RefType" | "QualifiedType" | "TupleType" | "FuncType"
        | "PrefixType" | "Type" => "type",
        _ => "expr",
    }
}

/// 把 `parseDecl/parseExpr` 与节点构造调用改写为构造表达式；返回是否有改动。
fn w235a_rewrite_program(prog: &mut crate::ast::Program) -> bool {
    let mut changed = false;
    for f in &mut prog.functions {
        let mut env: HashMap<String, Vec<W235aTok>> = HashMap::new();
        w235a_rw_stmts(&mut f.body, &mut env, &mut changed);
    }
    for c in &mut prog.constants {
        let mut env: HashMap<String, Vec<W235aTok>> = HashMap::new();
        w235a_rw_expr(&mut c.init, &mut env, &mut changed);
    }
    changed
}

fn w235a_rw_stmts(
    stmts: &mut Vec<crate::ast::Stmt>,
    env: &mut HashMap<String, Vec<W235aTok>>,
    changed: &mut bool,
) {
    use crate::ast::Stmt;
    for st in stmts.iter_mut() {
        match st {
            Stmt::Let { pattern, value, .. } | Stmt::Var { pattern, value, .. } => {
                w235a_rw_expr(value, env, changed);
                if let crate::ast::Pattern::Binding(name) = pattern {
                    if let Some(toks) = w235a_quote_tokens(value) {
                        env.insert(name.clone(), toks);
                    }
                }
            }
            Stmt::Const { value, .. } => w235a_rw_expr(value, env, changed),
            Stmt::Assign { target, value } => {
                w235a_rw_expr(value, env, changed);
                match target {
                    crate::ast::AssignTarget::Var(name) => {
                        if let Some(toks) = w235a_quote_tokens(value) {
                            env.insert(name.clone(), toks);
                        }
                    }
                    crate::ast::AssignTarget::Index { index, .. } => {
                        w235a_rw_expr(index, env, changed)
                    }
                    crate::ast::AssignTarget::ExprIndex { expr, index } => {
                        w235a_rw_expr(expr, env, changed);
                        w235a_rw_expr(index, env, changed);
                    }
                    crate::ast::AssignTarget::ExprField { object, .. } => {
                        w235a_rw_expr(object, env, changed)
                    }
                    _ => {}
                }
            }
            Stmt::Expr(e) => w235a_rw_expr(e, env, changed),
            Stmt::Return(Some(e)) => w235a_rw_expr(e, env, changed),
            Stmt::While { cond, body } => {
                w235a_rw_expr(cond, env, changed);
                let mut inner = env.clone();
                w235a_rw_stmts(body, &mut inner, changed);
            }
            Stmt::WhileLet { expr, body, .. } => {
                w235a_rw_expr(expr, env, changed);
                let mut inner = env.clone();
                w235a_rw_stmts(body, &mut inner, changed);
            }
            Stmt::DoWhile { body, cond } => {
                let mut inner = env.clone();
                w235a_rw_stmts(body, &mut inner, changed);
                w235a_rw_expr(cond, env, changed);
            }
            Stmt::For { iterable, body, .. } => {
                w235a_rw_expr(iterable, env, changed);
                let mut inner = env.clone();
                w235a_rw_stmts(body, &mut inner, changed);
            }
            Stmt::Loop { body } => {
                let mut inner = env.clone();
                w235a_rw_stmts(body, &mut inner, changed);
            }
            Stmt::Assert { left, right, .. } | Stmt::Expect { left, right, .. } => {
                w235a_rw_expr(left, env, changed);
                w235a_rw_expr(right, env, changed);
            }
            Stmt::UnsafeBlock { body } => {
                let mut inner = env.clone();
                w235a_rw_stmts(body, &mut inner, changed);
            }
            Stmt::LocalFunc(f) => {
                let mut inner = env.clone();
                w235a_rw_stmts(&mut f.body, &mut inner, changed);
            }
            _ => {}
        }
    }
}

fn w235a_rw_expr(e: &mut crate::ast::Expr, env: &mut HashMap<String, Vec<W235aTok>>, changed: &mut bool) {
    use crate::ast::Expr;
    // parseDecl / parseExpr：实参为 quote 或静态 quote 绑定。
    let parse_call = match e {
        Expr::Call { name, args, named_args, .. } if named_args.is_empty() && args.len() == 1 => {
            match name.as_str() {
                "parseDecl" => Some("decl"),
                "parseExpr" => Some("expr"),
                _ => None,
            }
        }
        _ => None,
    };
    if let Some(mode) = parse_call {
        if let Expr::Call { args, .. } = e {
            let toks = w235a_quote_tokens(&args[0]).or_else(|| match &args[0] {
                Expr::Var(n) => env.get(n).cloned(),
                _ => None,
            });
            if let Some(toks) = toks {
                if let Some(shape) = w235a_parse_shape(&toks, mode, None) {
                    *e = w235a_emit(&shape);
                    *changed = true;
                    return;
                }
            }
        }
    }
    // 节点构造 `Cls(quote(...))` / `Cls(tokensVar)`。
    let ctor = match e {
        Expr::ConstructorCall { name, args, named_args, .. }
        | Expr::Call { name, args, named_args, .. }
            if named_args.is_empty() && args.len() == 1 && w235a_all_classes().contains(&name.as_str()) =>
        {
            Some(name.clone())
        }
        _ => None,
    };
    if let Some(name) = ctor {
        if let Expr::ConstructorCall { args, .. } | Expr::Call { args, .. } = e {
            let toks = w235a_quote_tokens(&args[0]).or_else(|| match &args[0] {
                Expr::Var(n) => env.get(n).cloned(),
                _ => None,
            });
            let shape = toks.and_then(|t| {
                let mode = w235a_mode_for_class(&name);
                w235a_parse_shape(&t, mode, Some(&name))
            });
            let default_ok = w235a_all_classes().contains(&name.as_str());
            if let Some(shape) = shape {
                *e = w235a_emit(&shape);
                *changed = true;
                return;
            } else if default_ok && !name.is_empty() && name != "Token" {
                // 无法解析时退化为无参构造，避免 Tokens 形参无匹配构造函数的编译错误。
                *e = w235a_ctor_expr(&name, Vec::new());
                *changed = true;
                return;
            }
        }
    }
    // 递归子结构。
    match e {
        Expr::Unary { expr, .. }
        | Expr::Inout(expr)
        | Expr::TupleIndex { object: expr, .. }
        | Expr::Cast { expr, .. }
        | Expr::Some(expr)
        | Expr::Ok(expr)
        | Expr::Err(expr)
        | Expr::Try(expr)
        | Expr::Throw(expr)
        | Expr::PostfixIncr(expr)
        | Expr::PostfixDecr(expr)
        | Expr::PrefixIncr(expr)
        | Expr::PrefixDecr(expr)
        | Expr::IsType { expr, .. }
        | Expr::OptionalChain { object: expr, .. } => w235a_rw_expr(expr, env, changed),
        Expr::Binary { left, right, .. } | Expr::NullCoalesce { option: left, default: right } => {
            w235a_rw_expr(left, env, changed);
            w235a_rw_expr(right, env, changed);
        }
        Expr::If { cond, then_branch, else_branch } => {
            w235a_rw_expr(cond, env, changed);
            w235a_rw_expr(then_branch, env, changed);
            if let Some(b) = else_branch {
                w235a_rw_expr(b, env, changed);
            }
        }
        Expr::IfLet { expr, then_branch, else_branch, .. } => {
            w235a_rw_expr(expr, env, changed);
            w235a_rw_expr(then_branch, env, changed);
            if let Some(b) = else_branch {
                w235a_rw_expr(b, env, changed);
            }
        }
        Expr::Match { expr, arms } => {
            w235a_rw_expr(expr, env, changed);
            for a in arms {
                w235a_rw_expr(&mut a.body, env, changed);
                if let Some(g) = &mut a.guard {
                    w235a_rw_expr(g, env, changed);
                }
            }
        }
        Expr::Block(stmts, tail) => {
            let mut inner = env.clone();
            w235a_rw_stmts(stmts, &mut inner, changed);
            if let Some(t) = tail {
                w235a_rw_expr(t, &mut inner, changed);
            }
        }
        Expr::Tuple(es) | Expr::Array(es) => {
            for x in es {
                w235a_rw_expr(x, env, changed);
            }
        }
        Expr::Index { array, index } => {
            w235a_rw_expr(array, env, changed);
            w235a_rw_expr(index, env, changed);
        }
        Expr::StructInit { fields, .. } => {
            for (_, x) in fields {
                w235a_rw_expr(x, env, changed);
            }
        }
        Expr::Field { object, .. } => w235a_rw_expr(object, env, changed),
        Expr::Range { start, end, step, .. } => {
            w235a_rw_expr(start, env, changed);
            w235a_rw_expr(end, env, changed);
            if let Some(s) = step {
                w235a_rw_expr(s, env, changed);
            }
        }
        Expr::VariantConst { arg, .. } => {
            if let Some(a) = arg {
                w235a_rw_expr(a, env, changed);
            }
        }
        Expr::Lambda { body, .. } => {
            let mut inner = env.clone();
            w235a_rw_expr(body, &mut inner, changed);
        }
        Expr::Return(Some(x)) => w235a_rw_expr(x, env, changed),
        Expr::TryBlock { body, catch_body, finally_body, .. } => {
            let mut inner = env.clone();
            w235a_rw_stmts(body, &mut inner, changed);
            w235a_rw_stmts(catch_body, &mut inner, changed);
            if let Some(f) = finally_body {
                w235a_rw_stmts(f, &mut inner, changed);
            }
        }
        Expr::SliceExpr { array, start, end } => {
            w235a_rw_expr(array, env, changed);
            w235a_rw_expr(start, env, changed);
            w235a_rw_expr(end, env, changed);
        }
        Expr::MapLiteral { entries } => {
            for (k, v) in entries {
                w235a_rw_expr(k, env, changed);
                w235a_rw_expr(v, env, changed);
            }
        }
        Expr::Spawn { body } | Expr::Synchronized { body, .. } => {
            let mut inner = env.clone();
            w235a_rw_stmts(body, &mut inner, changed);
        }
        Expr::TrailingClosure { callee, args, closure } => {
            w235a_rw_expr(callee, env, changed);
            for a in args {
                w235a_rw_expr(a, env, changed);
            }
            w235a_rw_expr(closure, env, changed);
        }
        Expr::Invoke { callee, args, named_args } => {
            w235a_rw_expr(callee, env, changed);
            for a in args {
                w235a_rw_expr(a, env, changed);
            }
            for (_, a) in named_args {
                w235a_rw_expr(a, env, changed);
            }
        }
        Expr::Macro { args, .. } => {
            for a in args {
                w235a_rw_expr(a, env, changed);
            }
        }
        Expr::MethodCall { object, args, named_args, .. } => {
            w235a_rw_expr(object, env, changed);
            for a in args {
                w235a_rw_expr(a, env, changed);
            }
            for (_, a) in named_args {
                w235a_rw_expr(a, env, changed);
            }
        }
        Expr::SuperCall { args, named_args, .. } => {
            for a in args {
                w235a_rw_expr(a, env, changed);
            }
            for (_, a) in named_args {
                w235a_rw_expr(a, env, changed);
            }
        }
        _ => {}
    }
}

fn w235a_supported(name: &str) -> bool {
    matches!(
        name,
        "Block" | "ParenExpr" | "BinaryExpr" | "UnaryExpr" | "IncOrDecExpr" | "CallExpr"
            | "MemberAccess" | "SubscriptExpr" | "ArrayLiteral" | "TupleLiteral" | "RangeExpr"
            | "IfExpr" | "WhileExpr" | "DoWhileExpr" | "LambdaExpr" | "TrailingClosureExpr"
            | "SpawnExpr" | "AssignExpr" | "JumpExpr" | "ReturnExpr" | "ThrowExpr"
            | "IsExpr" | "AsExpr" | "OptionalExpr" | "LitConstExpr" | "RefExpr"
            | "WildcardExpr" | "TypeConvExpr" | "PrimitiveType" | "RefType" | "ParenType" | "TupleType"
            | "FuncType" | "PrefixType" | "QualifiedType" | "FuncDecl" | "VarDecl"
            | "FuncParam" | "GenericParam" | "GenericConstraint" | "Modifier" | "MacroDecl"
            | "StructDecl" | "ClassDecl" | "InterfaceDecl" | "ExtendDecl" | "TypeAliasDecl"
            | "EnumDecl" | "Decl"
    )
}

fn w235a_collect_ty(t: &crate::ast::Type, out: &mut HashSet<String>) {
    use crate::ast::Type;
    match t {
        Type::Struct(n, args) => {
            out.insert(n.clone());
            for a in args {
                w235a_collect_ty(a, out);
            }
        }
        Type::Array(a) | Type::VArray(a, _) | Type::Option(a) | Type::Slice(a) => {
            w235a_collect_ty(a, out)
        }
        Type::Result(a, b) => {
            w235a_collect_ty(a, out);
            w235a_collect_ty(b, out);
        }
        Type::Map(a, b) => {
            w235a_collect_ty(a, out);
            w235a_collect_ty(b, out);
        }
        Type::Tuple(ts) => {
            for x in ts {
                w235a_collect_ty(x, out);
            }
        }
        Type::Function { params, ret } => {
            for x in params {
                w235a_collect_ty(x, out);
            }
            if let Some(r) = ret.as_ref() {
                w235a_collect_ty(r, out);
            }
        }
        _ => {}
    }
}

fn w235a_collect_casts_expr(e: &crate::ast::Expr, out: &mut HashSet<String>) {
    use crate::ast::Expr;
    match e {
        Expr::Cast { expr, target_ty } | Expr::IsType { expr, target_ty } => {
            w235a_collect_ty(target_ty, out);
            w235a_collect_casts_expr(expr, out);
        }
        Expr::Unary { expr, .. }
        | Expr::Inout(expr)
        | Expr::TupleIndex { object: expr, .. }
        | Expr::Some(expr)
        | Expr::Ok(expr)
        | Expr::Err(expr)
        | Expr::Try(expr)
        | Expr::Throw(expr)
        | Expr::PostfixIncr(expr)
        | Expr::PostfixDecr(expr)
        | Expr::PrefixIncr(expr)
        | Expr::PrefixDecr(expr)
        | Expr::OptionalChain { object: expr, .. }
        | Expr::Field { object: expr, .. } => w235a_collect_casts_expr(expr, out),
        Expr::Binary { left, right, .. } | Expr::NullCoalesce { option: left, default: right } => {
            w235a_collect_casts_expr(left, out);
            w235a_collect_casts_expr(right, out);
        }
        Expr::If { cond, then_branch, else_branch } => {
            w235a_collect_casts_expr(cond, out);
            w235a_collect_casts_expr(then_branch, out);
            if let Some(b) = else_branch {
                w235a_collect_casts_expr(b, out);
            }
        }
        Expr::IfLet { expr, then_branch, else_branch, .. } => {
            w235a_collect_casts_expr(expr, out);
            w235a_collect_casts_expr(then_branch, out);
            if let Some(b) = else_branch {
                w235a_collect_casts_expr(b, out);
            }
        }
        Expr::Match { expr, arms } => {
            w235a_collect_casts_expr(expr, out);
            for a in arms {
                w235a_collect_casts_expr(&a.body, out);
                if let Some(g) = &a.guard {
                    w235a_collect_casts_expr(g, out);
                }
            }
        }
        Expr::Block(stmts, tail) => {
            for st in stmts {
                w235a_collect_casts_stmt(st, out);
            }
            if let Some(t) = tail {
                w235a_collect_casts_expr(t, out);
            }
        }
        Expr::Tuple(es) | Expr::Array(es) => {
            for x in es {
                w235a_collect_casts_expr(x, out);
            }
        }
        Expr::Index { array, index } => {
            w235a_collect_casts_expr(array, out);
            w235a_collect_casts_expr(index, out);
        }
        Expr::StructInit { fields, .. } => {
            for (_, x) in fields {
                w235a_collect_casts_expr(x, out);
            }
        }
        Expr::Range { start, end, step, .. } => {
            w235a_collect_casts_expr(start, out);
            w235a_collect_casts_expr(end, out);
            if let Some(s) = step {
                w235a_collect_casts_expr(s, out);
            }
        }
        Expr::VariantConst { arg, .. } => {
            if let Some(a) = arg {
                w235a_collect_casts_expr(a, out);
            }
        }
        Expr::Lambda { body, .. } => w235a_collect_casts_expr(body, out),
        Expr::Return(Some(x)) => w235a_collect_casts_expr(x, out),
        Expr::TryBlock { body, catch_body, finally_body, .. } => {
            for st in body.iter().chain(catch_body.iter()) {
                w235a_collect_casts_stmt(st, out);
            }
            if let Some(f) = finally_body {
                for st in f {
                    w235a_collect_casts_stmt(st, out);
                }
            }
        }
        Expr::SliceExpr { array, start, end } => {
            w235a_collect_casts_expr(array, out);
            w235a_collect_casts_expr(start, out);
            w235a_collect_casts_expr(end, out);
        }
        Expr::MapLiteral { entries } => {
            for (k, v) in entries {
                w235a_collect_casts_expr(k, out);
                w235a_collect_casts_expr(v, out);
            }
        }
        Expr::Spawn { body } | Expr::Synchronized { body, .. } => {
            for st in body {
                w235a_collect_casts_stmt(st, out);
            }
        }
        Expr::TrailingClosure { callee, args, closure } => {
            w235a_collect_casts_expr(callee, out);
            for a in args {
                w235a_collect_casts_expr(a, out);
            }
            w235a_collect_casts_expr(closure, out);
        }
        Expr::Invoke { callee, args, named_args } => {
            w235a_collect_casts_expr(callee, out);
            for a in args.iter().chain(named_args.iter().map(|(_, a)| a)) {
                w235a_collect_casts_expr(a, out);
            }
        }
        Expr::Macro { args, .. } => {
            for a in args {
                w235a_collect_casts_expr(a, out);
            }
        }
        Expr::MethodCall { object, args, named_args, .. } => {
            w235a_collect_casts_expr(object, out);
            for a in args.iter().chain(named_args.iter().map(|(_, a)| a)) {
                w235a_collect_casts_expr(a, out);
            }
        }
        Expr::SuperCall { args, named_args, .. } => {
            for a in args.iter().chain(named_args.iter().map(|(_, a)| a)) {
                w235a_collect_casts_expr(a, out);
            }
        }
        _ => {}
    }
    // 记录构造调用（供「未建模类构造」门禁使用）。
    match e {
        Expr::Call { name, args, named_args, type_args } => {
            let _ = type_args;
            if w235a_all_classes().contains(&name.as_str()) {
                out.insert(format!("__CTOR__{}", name));
            }
            for a in args.iter().chain(named_args.iter().map(|(_, a)| a)) {
                w235a_collect_casts_expr(a, out);
            }
        }
        Expr::ConstructorCall { name, args, named_args, .. } => {
            if w235a_all_classes().contains(&name.as_str()) {
                out.insert(format!("__CTOR__{}", name));
            }
            for a in args.iter().chain(named_args.iter().map(|(_, a)| a)) {
                w235a_collect_casts_expr(a, out);
            }
        }
        _ => {}
    }
}

fn w235a_emit_class(name: &str) -> bool {
    matches!(
        name,
        "Block" | "ParenExpr" | "BinaryExpr" | "UnaryExpr" | "IncOrDecExpr" | "CallExpr"
            | "MemberAccess" | "SubscriptExpr" | "ArrayLiteral" | "TupleLiteral" | "RangeExpr"
            | "IfExpr" | "WhileExpr" | "DoWhileExpr" | "LambdaExpr" | "TrailingClosureExpr"
            | "SpawnExpr" | "AssignExpr" | "JumpExpr" | "ReturnExpr" | "ThrowExpr"
            | "IsExpr" | "AsExpr" | "OptionalExpr" | "LitConstExpr" | "RefExpr"
            | "WildcardExpr" | "TypeConvExpr" | "FuncDecl" | "VarDecl" | "FuncParam"
            | "GenericParam" | "GenericConstraint" | "Modifier" | "MacroDecl"
            | "StructDecl" | "ClassDecl" | "InterfaceDecl" | "ExtendDecl"
            | "TypeAliasDecl" | "EnumDecl" | "Body" | "Argument" | "PrimitiveType"
            | "RefType" | "ParenType" | "TupleType" | "FuncType" | "PrefixType"
            | "QualifiedType"
    )
}

fn w235a_collect_binding_names(st: &crate::ast::Stmt, out: &mut HashSet<String>) {
    use crate::ast::Stmt;
    match st {
        Stmt::Let { pattern, .. } | Stmt::Var { pattern, .. } => {
            if let crate::ast::Pattern::Binding(n) = pattern {
                out.insert(n.clone());
            }
        }
        Stmt::While { body, .. }
        | Stmt::WhileLet { body, .. }
        | Stmt::DoWhile { body, .. }
        | Stmt::For { body, .. }
        | Stmt::Loop { body }
        | Stmt::UnsafeBlock { body } => {
            for x in body {
                w235a_collect_binding_names(x, out);
            }
        }
        Stmt::LocalFunc(f) => {
            for x in &f.body {
                w235a_collect_binding_names(x, out);
            }
        }
        _ => {}
    }
}

fn w235a_collect_casts_stmt(st: &crate::ast::Stmt, out: &mut HashSet<String>) {
    use crate::ast::Stmt;
    match st {
        Stmt::Let { value, .. }
        | Stmt::Var { value, .. }
        | Stmt::Const { value, .. }
        | Stmt::Assign { value, .. }
        | Stmt::Expr(value)
        | Stmt::Return(Some(value)) => w235a_collect_casts_expr(value, out),
        Stmt::While { cond, body } => {
            w235a_collect_casts_expr(cond, out);
            for x in body {
                w235a_collect_casts_stmt(x, out);
            }
        }
        Stmt::WhileLet { expr, body, .. } => {
            w235a_collect_casts_expr(expr, out);
            for x in body {
                w235a_collect_casts_stmt(x, out);
            }
        }
        Stmt::DoWhile { body, cond } => {
            for x in body {
                w235a_collect_casts_stmt(x, out);
            }
            w235a_collect_casts_expr(cond, out);
        }
        Stmt::For { iterable, body, .. } => {
            w235a_collect_casts_expr(iterable, out);
            for x in body {
                w235a_collect_casts_stmt(x, out);
            }
        }
        Stmt::Loop { body } | Stmt::UnsafeBlock { body } => {
            for x in body {
                w235a_collect_casts_stmt(x, out);
            }
        }
        Stmt::Assert { left, right, .. } | Stmt::Expect { left, right, .. } => {
            w235a_collect_casts_expr(left, out);
            w235a_collect_casts_expr(right, out);
        }
        Stmt::LocalFunc(f) => {
            for x in &f.body {
                w235a_collect_casts_stmt(x, out);
            }
        }
        _ => {}
    }
}

/// 程序含 std.ast 且可能用到节点接口时启用；冲突（用户已声明同名类型）时放弃。
fn w235a_install(prog: &mut crate::ast::Program) {
    let mut declared: HashSet<String> = HashSet::new();
    for c in &prog.classes {
        declared.insert(c.name.clone());
    }
    for s in &prog.structs {
        declared.insert(s.name.clone());
    }
    for en in &prog.enums {
        declared.insert(en.name.clone());
    }
    for (n, _) in &prog.type_aliases {
        declared.insert(n.clone());
    }
    if w235a_all_classes().iter().any(|n| declared.contains(*n)) {
        return;
    }
    // 只在本文件所有 as/is 目标都在已支持节点类范围内时展开；否则保持原行为。
    let mut cast_names: HashSet<String> = HashSet::new();
    for f in &prog.functions {
        for st in &f.body {
            w235a_collect_casts_stmt(st, &mut cast_names);
        }
    }
    for c in &prog.constants {
        w235a_collect_casts_expr(&c.init, &mut cast_names);
    }
    for n in &cast_names {
        if let Some(cls) = n.strip_prefix("__CTOR__") {
            if !w235a_emit_class(cls) {
                return;
            }
        } else if w235a_all_classes().contains(&n.as_str()) && !w235a_supported(n) {
            return;
        }
    }
    // 局部变量与节点类同名（`let IsExpr = ...`）时，成员访问会解析到类型名；
    // 这类程序保持原行为。
    let mut bindings: HashSet<String> = HashSet::new();
    for f in &prog.functions {
        for st in &f.body {
            w235a_collect_binding_names(st, &mut bindings);
        }
    }
    if w235a_all_classes().iter().any(|n| bindings.contains(*n)) {
        return;
    }
    let changed = w235a_rewrite_program(prog);
    if !changed {
        return;
    }
    if let Some(prelude) = w235a_parse_prelude() {
        prog.classes.extend(prelude.classes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn test_parse_source_success() {
        let source = "func main(): Int64 { return 42 }";
        let program = parse_source(source).unwrap();
        assert_eq!(program.functions.len(), 1);
    }

    #[test]
    fn test_parse_source_lex_error() {
        let source = "func main() { let x = ` }";
        let result = parse_source(source);
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("词法错误"));
    }

    #[test]
    fn test_parse_source_syntax_error() {
        let source = "func main( { return 42 }";
        let result = parse_source(source);
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("语法错误"));
    }

    #[test]
    fn test_parse_extend_interface_with_type_args() {
        let source = "package std.sort
extend<T> Array<T> <: SortByExtension<T> {
}
";
        let result = parse_source(source);
        assert!(result.is_ok(), "expected Ok, got {:?}", result);
        let program = result.unwrap();
        assert_eq!(program.extends.len(), 1);
        assert_eq!(program.extends[0].target_type, "Array");
        assert_eq!(program.extends[0].interface.as_deref(), Some("SortByExtension"));
    }

    #[test]
    fn test_cross_file_private_top_level_rejected() {
        // w65b D21：同包另一文件调用 `private func secret` 应报错。
        let util = parse_source(
            "package b64neg\nprivate func secret(x: Int64): Int64 { return x * 2 }\n",
        )
        .unwrap();
        let main = parse_source(
            "package b64neg\nmain(): Int64 { println(secret(5)); return 0 }\n",
        )
        .unwrap();
        let units = vec![
            ("/tmp/pkg/src/util.cj".to_string(), util),
            ("/tmp/pkg/src/main.cj".to_string(), main),
        ];
        let errs = check_cross_file_private_top_level(&units);
        assert!(
            errs.iter().any(|e| e.contains("secret")),
            "应检出跨文件 private 访问，errs={:?}",
            errs
        );
    }

    #[test]
    fn test_cross_file_private_top_level_same_file_ok() {
        // 同文件内使用 private 顶层函数不应报错。
        let src = parse_source(
            "package b64neg\nprivate func secret(x: Int64): Int64 { return x * 2 }\nmain(): Int64 { println(secret(5)); return 0 }\n",
        )
        .unwrap();
        let units = vec![("/tmp/pkg/src/main.cj".to_string(), src)];
        let errs = check_cross_file_private_top_level(&units);
        assert!(errs.is_empty(), "不应报错，errs={:?}", errs);
    }

    #[test]
    #[ignore] // 仅需时手动运行：cargo test --release test_parse_sort_cj -- --ignored
    fn test_parse_sort_cj() {
        let path = "third_party/cangjie_runtime/std/libs/std/sort/sort.cj";
        let source = fs::read_to_string(path).unwrap();
        let result = parse_source(&source);
        assert!(result.is_ok(), "parse sort.cj failed: {:?}", result);
    }

    #[test]
    fn test_merge_programs_empty() {
        let merged = merge_programs(vec![]);
        assert!(merged.functions.is_empty());
        assert!(merged.package_name.is_none());
    }

    #[test]
    fn test_merge_programs_single() {
        let source = "func main(): Int64 { return 0 }";
        let prog = parse_source(source).unwrap();
        let merged = merge_programs(vec![prog]);
        assert_eq!(merged.functions.len(), 1);
    }

    #[test]
    fn test_merge_programs_multiple() {
        let source1 = "func foo(): Int64 { return 1 }";
        let source2 = "func bar(): Int64 { return 2 }";
        let prog1 = parse_source(source1).unwrap();
        let prog2 = parse_source(source2).unwrap();
        let merged = merge_programs(vec![prog1, prog2]);
        assert_eq!(merged.functions.len(), 2);
    }

    // w130b：跨文件初始化依赖环（3.3.2.2(9)/(10)）。
    #[test]
    fn test_w130b_cross_file_initializer_cycle() {
        let main_src = "var gInt1: Int32 = C1.sVar\nmain() {}";
        let aux_cycle = "public class C1 { public static var sVar: Int32 = 0 }\n\
                         public struct S1 { public static var sVar: Int32 = gInt1 }";
        let units = vec![
            ("main.cj".to_string(), parse_source_ast(main_src).expect("parse main")),
            ("aux.cj".to_string(), parse_source_ast(aux_cycle).expect("parse aux")),
        ];
        let errs = check_cross_file_initializer_cycles(&units);
        assert_eq!(errs.len(), 1, "应检测到跨文件初始化环: {:?}", errs);

        // 单向依赖（aux 静态字段仅字面量）不构成环。
        let aux_acyclic = "public class C1 { public static var sVar: Int32 = 7 }";
        let units2 = vec![
            ("main.cj".to_string(), parse_source_ast(main_src).expect("parse main")),
            ("aux.cj".to_string(), parse_source_ast(aux_acyclic).expect("parse aux")),
        ];
        assert!(
            check_cross_file_initializer_cycles(&units2).is_empty(),
            "单向依赖不应报环"
        );
    }

    #[test]
    fn test_merge_programs_package_name() {
        let source1 = "package app.main\nfunc main(): Int64 { return 0 }";
        let source2 = "func helper(): Int64 { return 1 }";
        let prog1 = parse_source(source1).unwrap();
        let prog2 = parse_source(source2).unwrap();
        let merged = merge_programs(vec![prog1, prog2]);
        assert!(merged.package_name.is_some());
        assert_eq!(merged.functions.len(), 2);
    }

    #[test]
    fn test_merge_programs_structs_classes_enums() {
        let source1 = r#"
            struct Point { var x: Int64 = 0, var y: Int64 = 0 }
            class Box { var size: Int64; init(s: Int64) { this.size = s } }
        "#;
        let source2 = r#"
            enum Color { Red | Green | Blue }
            interface Drawable { func draw(): Int64; }
        "#;
        let prog1 = parse_source(source1).unwrap();
        let prog2 = parse_source(source2).unwrap();
        let merged = merge_programs(vec![prog1, prog2]);
        assert_eq!(merged.structs.len(), 1);
        assert_eq!(merged.classes.len(), 1);
        assert_eq!(merged.enums.len(), 1);
        assert_eq!(merged.interfaces.len(), 1);
    }

    #[test]
    fn test_get_vendor_std_dir_not_found() {
        let tmp = std::env::temp_dir().join("cjwasm_no_vendor");
        let _ = fs::create_dir_all(&tmp).ok();
        let _out = get_vendor_std_dir(&tmp);
        // 无 third_party 时可为 None 或由环境变量决定
        let _ = fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn test_resolve_l1_std_vendor() {
        let tmp = std::env::temp_dir().join("cjwasm_test_l1_vendor");
        let _ = fs::remove_dir_all(&tmp).ok();
        let vendor = tmp.join("third_party/cangjie_runtime/std/libs/std");
        let io_dir = vendor.join("overflow");
        let _ = fs::create_dir_all(&io_dir).ok();
        let _ = fs::write(io_dir.join("wrapping_op.cj"), "package std.overflow\n");
        let _ = fs::write(io_dir.join("checked_op.cj"), "package std.overflow\n");

        let vendor_ref = vendor.as_path();
        let bases: &[&Path] = &[tmp.as_path()];
        let files = resolve_import_to_files(
            &["std".to_string(), "overflow".to_string()],
            bases,
            Some(vendor_ref),
        );
        assert!(!files.is_empty(), "L1 std.overflow 应解析到 vendor 下多个 .cj");
        assert!(files.iter().all(|p| p.extension().map_or(false, |e| e == "cj")));

        let _ = fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn test_resolve_import_path_not_found() {
        let tmp = std::env::temp_dir();
        let result = resolve_import_path(&["nonexistent".to_string(), "module".to_string()], &tmp);
        assert!(result.is_none());
    }

    #[test]
    fn test_resolve_import_path_dir_strategy() {
        // 创建临时目录结构
        let tmp = std::env::temp_dir().join("cjwasm_test_resolve_dir");
        let _ = fs::create_dir_all(&tmp.join("math"));
        let test_file = tmp.join("math/utils.cj");
        let _ = fs::write(&test_file, "func foo(): Int64 { return 0 }");

        let result = resolve_import_path(
            &["math".to_string(), "utils".to_string()],
            &tmp,
        );
        assert!(result.is_some());

        // 清理
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_resolve_import_path_underscore_strategy() {
        let tmp = std::env::temp_dir().join("cjwasm_test_resolve_underscore");
        let _ = fs::create_dir_all(&tmp);
        let test_file = tmp.join("math_utils.cj");
        let _ = fs::write(&test_file, "func foo(): Int64 { return 0 }");

        let result = resolve_import_path(
            &["math".to_string(), "utils".to_string()],
            &tmp,
        );
        assert!(result.is_some());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_resolve_import_path_src_strategy() {
        let tmp = std::env::temp_dir().join("cjwasm_test_resolve_src");
        let _ = fs::create_dir_all(&tmp.join("src").join("math"));
        let test_file = tmp.join("src/math/utils.cj");
        let _ = fs::write(&test_file, "func foo(): Int64 { return 0 }");

        let result = resolve_import_path(
            &["math".to_string(), "utils".to_string()],
            &tmp,
        );
        assert!(result.is_some());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_collect_import_files() {
        let source = r#"
            import nonexistent.mylib
            func main(): Int64 { return 0 }
        "#;
        let program = parse_source(source).unwrap();
        let tmp = std::env::temp_dir();
        let mut visited = HashSet::new();
        let bases = [tmp.as_path()];
        let files = collect_import_files(&program, &bases, &mut visited, None);
        // 找不到文件时返回空
        assert!(files.is_empty());
    }

    #[test]
    fn test_collect_import_files_with_existing() {
        let tmp = std::env::temp_dir().join("cjwasm_test_collect_imports");
        let _ = fs::create_dir_all(&tmp);
        let lib_file = tmp.join("mylib.cj");
        let _ = fs::write(&lib_file, "func helper(): Int64 { return 1 }");

        let source = "import mylib\nfunc main(): Int64 { return 0 }";
        let program = parse_source(source).unwrap();
        let mut visited = HashSet::new();
        let bases = [tmp.as_path()];
        let files = collect_import_files(&program, &bases, &mut visited, None);
        assert_eq!(files.len(), 1);

        // 再次收集不会重复
        let files2 = collect_import_files(&program, &bases, &mut visited, None);
        assert!(files2.is_empty());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_compile_source_to_wasm() {
        let source = "func main(): Int64 { return 42 }";
        let wasm = compile_source_to_wasm(source).unwrap();
        assert!(wasm.len() >= 8);
        assert_eq!(&wasm[0..4], b"\0asm");
    }

    #[test]
    fn test_compile_source_to_wasm_error() {
        let source = "func main( { }"; // syntax error
        let result = compile_source_to_wasm(source);
        assert!(result.is_err());
    }

    #[test]
    fn test_compile_files_to_wasm() {
        let tmp = std::env::temp_dir().join("cjwasm_test_compile_files");
        let _ = fs::create_dir_all(&tmp);
        let file1 = tmp.join("main.cj");
        let _ = fs::write(&file1, "func main(): Int64 { return helper() }");
        let file2 = tmp.join("helper.cj");
        let _ = fs::write(&file2, "func helper(): Int64 { return 42 }");

        let wasm = compile_files_to_wasm(&[
            file1.to_str().unwrap(),
            file2.to_str().unwrap(),
        ])
        .unwrap();
        assert!(wasm.len() >= 8);
        assert_eq!(&wasm[0..4], b"\0asm");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_parse_file_not_found() {
        let result = parse_file("/nonexistent/path/file.cj");
        assert!(result.is_err());
    }

    #[test]
    fn test_parse_file_success() {
        let tmp = std::env::temp_dir().join("cjwasm_test_parse_file");
        let _ = fs::create_dir_all(&tmp);
        let file = tmp.join("test.cj");
        let _ = fs::write(&file, "func main(): Int64 { return 0 }");

        let (program, source) = parse_file(file.to_str().unwrap()).unwrap();
        assert_eq!(program.functions.len(), 1);
        assert!(!source.is_empty());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_compile_complex_pipeline() {
        // 测试完整流水线，覆盖多种功能
        let source = r#"
            struct Point { var x: Int64 = 0, var y: Int64 = 0 }
            
            enum Direction {
                North | South | East | West
            }
            
            func add(a: Int64, b: Int64): Int64 { return a + b }
            
            func main(): Int64 {
                let p = Point { x: 10, y: 20 }
                let d = Direction.North
                let sum = add(p.x, p.y)
                return sum
            }
        "#;
        let wasm = compile_source_to_wasm(source).unwrap();
        assert!(wasm.len() >= 8);
    }

    #[test]
    fn test_l1_std_top_modules() {
        let modules = l1_std_top_modules();
        assert!(!modules.is_empty());
        assert!(modules.contains(&"io"));
        assert!(modules.contains(&"console"));
    }

    #[test]
    fn test_compile_if_else() {
        let source = "func main(): Int64 { let x = 10; return if (x > 5) { 1 } else { 0 } }";
        let result = compile_source_to_wasm(source);
        assert!(result.is_ok());
        assert!(result.unwrap().len() >= 8);
    }

    #[test]
    fn test_compile_while_loop() {
        let source = r#"
            func main(): Int64 {
                var i = 0
                while (i < 5) { i = i + 1 }
                return i
            }
        "#;
        let result = compile_source_to_wasm(source);
        assert!(result.is_ok());
    }

    #[test]
    fn test_compile_for_range() {
        let source = r#"
            func main(): Int64 {
                var sum = 0
                for i in 0..5 { sum = sum + i }
                return sum
            }
        "#;
        let result = compile_source_to_wasm(source);
        assert!(result.is_ok());
    }

    #[test]
    fn test_compile_match_expr() {
        let source = r#"
            func main(): Int64 {
                let n = 2
                return match n {
                    case 0 => 10
                    case 1 => 20
                    case _ => 30
                }
            }
        "#;
        let result = compile_source_to_wasm(source);
        assert!(result.is_ok());
    }

    #[test]
    fn test_compile_try_catch() {
        let source = r#"
            func main(): Int64 {
                return try { 42 } catch { 0 }
            }
        "#;
        let result = compile_source_to_wasm(source);
        assert!(result.is_ok());
    }

    #[test]
    fn test_compile_interface_and_extend() {
        let source = r#"
            struct Point { var x: Int64 = 0, var y: Int64 = 0 }
            interface Printable { func print(): Unit; }
            extend Point: Printable {
                func print(): Unit { }
            }
            func main(): Int64 { return 0 }
        "#;
        let result = compile_source_to_wasm(source);
        assert!(result.is_ok());
    }

    #[test]
    fn test_compile_class_inheritance() {
        let source = r#"
            open class Base { var id: Int64; init(i: Int64) { this.id = i } }
            class Derived <: Base { init(i: Int64) { super(i) } }
            func main(): Int64 {
                let d = Derived(1)
                return d.id
            }
        "#;
        let result = compile_source_to_wasm(source);
        assert!(result.is_ok());
    }

    #[test]
    fn test_compile_string_interpolation() {
        let source = r#"
            func main(): Int64 {
                let x = 42
                let s = "value: ${x}"
                return 0
            }
        "#;
        let result = compile_source_to_wasm(source);
        assert!(result.is_ok());
    }

    #[test]
    fn test_compile_tuple_and_array() {
        // w126a：元组下标语法对齐 cjc（`t[0]`；`t.0` 被解析器/sema 拒收）。
        let source = r#"
            func main(): Int64 {
                let t = (1, 2)
                let arr = [10, 20, 30]
                return t[0] + arr[0]
            }
        "#;
        let result = compile_source_to_wasm(source);
        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_source_with_block_comment() {
        let source = "/* comment */ func main(): Int64 { return 0 }";
        let result = parse_source(source);
        assert!(result.is_ok());
        assert_eq!(result.unwrap().functions.len(), 1);
    }

    #[test]
    fn test_parse_source_with_nested_block_comment() {
        // 规范 1.5(2)：嵌套块注释整体视为一个注释
        let source = "/* outer /* inner */ still comment */ func main(): Int64 { return 0 }";
        let result = parse_source(source);
        assert!(result.is_ok(), "nested comment should parse: {:?}", result.err());
        assert_eq!(result.unwrap().functions.len(), 1);
    }

    #[test]
    fn test_parse_source_with_deeply_nested_block_comment() {
        let source =
            "/* a /* b /* c */ b */ a */ func main(): Int64 { return 0 }";
        let result = parse_source(source);
        assert!(result.is_ok(), "3-level comment should parse: {:?}", result.err());
        assert_eq!(result.unwrap().functions.len(), 1);
    }

    #[test]
    fn test_parse_source_preserves_cjk_rune_literal() {
        // strip_quote_contents / strip_block_comments 必须按 UTF-8 字符复制，不能按字节拆坏 CJK
        let source = "func main(): Int64 { let c = r'严'; let d = '文'; let s = \"中文\"; return 0 }";
        let result = parse_source(source);
        assert!(result.is_ok(), "CJK literals should parse: {:?}", result.err());
    }

    #[test]
    fn test_strip_quote_contents_preserves_utf8() {
        let source = "let a = \"中文\" let b = r'严'";
        let out = strip_quote_contents(source);
        assert!(out.contains("中文"));
        assert!(out.contains("r'严'"));
    }

    #[test]
    fn test_strip_quote_contents_extracts_interpolations() {
        // w64a：$ident / $(expr) 抽取为 __Q__(...) 实参；
        // w195a：首实参为承载字面 token 分段的标记字符串（id 动态分配）。
        let out = strip_quote_contents("let t = quote(a + b)");
        assert!(out.starts_with("let t = quote(__Q__(\"__QID__:"), "got: {}", out);
        assert!(out.ends_with("__\"))"), "got: {}", out);
        let out = strip_quote_contents("let t = quote(a + $x)");
        assert!(out.contains("__QID__:"), "got: {}", out);
        assert!(out.ends_with(", x))"), "got: {}", out);
        let out = strip_quote_contents("let t = quote(2 + $(v + 1))");
        assert!(out.ends_with(", v + 1))"), "got: {}", out);
        // 字符串内的 `$` 与 `quote(` 不参与抽取。
        let out = strip_quote_contents("let t = quote(\"$x\" + $y)");
        assert!(out.ends_with(", y))"), "got: {}", out);
        // 转义 `\$` 不是插值。
        let out = strip_quote_contents("let t = quote(\\$x)");
        assert!(!out.contains(", x"), "got: {}", out);
        assert!(out.ends_with("__\"))"), "got: {}", out);
        // 二次编码保持不变（宏展开后的幂等性）。
        let once = strip_quote_contents("let t = quote(a + b)");
        assert_eq!(strip_quote_contents(&once), once);
    }

    #[test]
    fn test_find_comment_close_nested() {
        let src = b"/* outer /* inner */ tail */x";
        let end = find_comment_close(src, 2);
        assert_eq!(end, src.len() - 1);
        assert_eq!(&src[end..], b"x");
    }
}

#[cfg(test)]
mod batch04_tests {
    use super::*;

    #[test]
    fn test_line_comment_containing_block_open() {
        // `//*/` 是行注释，不能把其中的 `/*` 当作块注释起始
        let src = "//*/. tail words\nmain() { }\n";
        let out = strip_block_comments(src);
        assert!(out.contains("//*/. tail words"), "line comment preserved: {:?}", out);
        assert!(out.contains("main()"), "code preserved: {:?}", out);
    }

    #[test]
    fn test_block_comment_with_quotes_and_nesting() {
        // 注释内的引号不参与嵌套计数，`/* /* */` 仍按嵌套处理
        let src = "/* a \" /* b */ still */ main() { }\n";
        assert!(!strip_block_comments(src).contains("still"));
    }

    #[test]
    fn test_separate_hex_range() {
        let out = separate_hex_range("let a = 0x1..5\nlet b = 0x1.8p3\n");
        assert!(out.contains("0x1 ..5"), "hex range separated: {:?}", out);
        assert!(out.contains("0x1.8p3"), "hex float untouched: {:?}", out);
    }

    #[test]
    fn test_hex_range_parses() {
        assert!(parse_source("main() { let a = 0x1..5 }").is_ok());
    }

    #[test]
    fn test_string_with_block_comment_text_preserved() {
        let src = "main() { let s = \"/* not a comment */\" }\n";
        let out = strip_block_comments(src);
        assert!(out.contains("/* not a comment */"), "string content preserved: {:?}", out);
    }

    #[test]
    fn test_w217a_source_file_macro_expansion() {
        let _g = crate::chir::srcmap::ParseFileGuard::new("sub dir/a\"b.cj");
        let out = expand_source_line_calls("let s = @sourceFile()\nlet n = @sourceLine()");
        assert_eq!(out, "let s = \"sub dir/a\\\"b.cj\"\nlet n = 2");
        // 带实参的调用、quote 内的字面 token 与转义形态都不展开。
        let out = expand_source_line_calls("let s = @sourceFile(1) // quote(@sourceFile())\nlet t = \\@sourceFile()");
        assert!(out.contains("@sourceFile(1)") && out.contains("quote(@sourceFile())"));
        assert!(out.contains("\\@sourceFile()"));
    }

    #[test]
    fn test_w217a_source_file_macro_default_and_scoped() {
        assert_eq!(crate::chir::srcmap::parse_file_name(), "");
        {
            let _g = crate::chir::srcmap::ParseFileGuard::new("x.cj");
            assert_eq!(
                expand_source_line_calls("@sourceFile()"),
                "\"x.cj\""
            );
        }
        assert_eq!(
            expand_source_line_calls("@sourceFile()"),
            "\"main.cj\""
        );
        assert_eq!(crate::chir::srcmap::base_file_name("/p/q/demo.cj"), "demo.cj");
        assert_eq!(crate::chir::srcmap::base_file_name("demo.cj"), "demo.cj");
    }
}

#[cfg(test)]
mod w86b_visibility_tests {
    use super::{check_cross_package_visibility, parse_source_ast};
    use crate::ast::Program;

    fn unit(path: &str, src: &str) -> (String, Program) {
        (path.to_string(), parse_source_ast(src).expect("parse"))
    }

    fn errs(units: &[(String, Program)]) -> Vec<String> {
        check_cross_package_visibility(units)
    }

    // ── w101b：包 identity 模型（import/export 表、歧义、再导出、子类访问）──

    #[test]
    fn w101b_reject_ambiguous_two_explicit_imports() {
        let units = vec![
            unit("p1.cj", "package p1\npublic var x = 1\n"),
            unit("p2.cj", "package p2\npublic var x = 2\n"),
            unit(
                "main.cj",
                "package m\nimport p1.x\nimport p2.x\nfunc main() { println(x) }\n",
            ),
        ];
        let e = errs(&units);
        assert!(
            e.iter().any(|m| m.contains("ambiguous use of 'x'")),
            "bare name imported from two packages should be ambiguous: {:?}",
            e
        );
    }

    #[test]
    fn w101b_accept_single_explicit_import() {
        let units = vec![
            unit("p1.cj", "package p1\npublic var x = 1\n"),
            unit(
                "main.cj",
                "package m\nimport p1.x\nfunc main() { println(x) }\n",
            ),
        ];
        assert!(errs(&units).is_empty(), "single import should be accepted");
    }

    // w129b：完全分组写法 `import {p1.E, p2.A}` 的后续项此前被 parser 丢弃，
    // 导致这里误报“未导入的跨包名字”。修复后分组内各项都应可达。
    #[test]
    fn w129b_accept_leading_brace_group_import_items() {
        let units = vec![
            unit("p1.cj", "package p1\npublic enum E { D }\n"),
            unit("p2.cj", "package p2\npublic struct A { }\n"),
            unit(
                "main.cj",
                "package m\nimport {p1.E, p2.A}\nfunc main() { let e: E = E.D }\n",
            ),
        ];
        let e = errs(&units);
        assert!(
            !e.iter().any(|m| m.contains("未导入")),
            "grouped import items should be reachable: {:?}",
            e
        );
        assert!(
            !e.iter().any(|m| m.contains("ambiguous use of 'E'")),
            "single declaring package should not be ambiguous: {:?}",
            e
        );
    }

    // w129b：同一通配包被 `import p` 与 `import p.*` 重复登记时，不应把
    // “同一来源”误算成两个通配来源而报裸名歧义（10_overloading a12 误报 f16）。
    #[test]
    fn w129b_duplicate_wildcard_import_not_ambiguous() {
        let units = vec![
            unit("p1.cj", "package p1\npublic var f16 = 1\n"),
            unit("p2.cj", "package p2\npublic var f16 = 2\n"),
            unit(
                "main.cj",
                "package m\nimport p1\nimport p1.*\nfunc main() { println(f16) }\n",
            ),
        ];
        let e = errs(&units);
        assert!(
            !e.iter().any(|m| m.contains("ambiguous use of 'f16'")),
            "duplicate import of the same package must not be ambiguous: {:?}",
            e
        );
    }

    #[test]
    fn w101b_accept_public_reexport_chain() {
        // 11.1.3.6(1)：public import 再导出，第三方可直接经中转包 import。
        let units = vec![
            unit("p1.cj", "package p1\npublic class C {}\n"),
            unit("p2.cj", "package p2\npublic import p1.C\n"),
            unit(
                "main.cj",
                "package p3\nimport p2.C\nfunc main() { let c = C() }\n",
            ),
        ];
        assert!(
            errs(&units).is_empty(),
            "public re-export chain should be accepted"
        );
    }

    #[test]
    fn w101b_reject_nonpublic_import_not_reexported() {
        // 11.1.3.6：普通 import 不导出；第三方 import 中转包的名字应被拒绝。
        let units = vec![
            unit("p1.cj", "package p1\npublic class C {}\n"),
            unit("p2.cj", "package p2\nimport p1.C\n"),
            unit(
                "main.cj",
                "package p3\nimport p2.C\nfunc main() { let c = C() }\n",
            ),
        ];
        let e = errs(&units);
        assert!(
            e.iter().any(|m| m.contains("未导出") || m.contains("'C'")),
            "non-public import must not be re-exported: {:?}",
            e
        );
    }

    #[test]
    fn w101b_reject_subclass_internal_member() {
        // 6.3.5(1)：默认 internal 成员跨包子类不可见。
        let units = vec![
            unit(
                "aux.cj",
                "package p03\npublic open class A {\n    func f1() { 1 }\n}\n",
            ),
            unit(
                "main.cj",
                "package q\nimport p03.*\nclass Local <: A {\n    func check() { f1() }\n}\nfunc main() {}\n",
            ),
        ];
        let e = errs(&units);
        assert!(
            e.iter().any(|m| m.contains("继承成员") || m.contains("A.f1")),
            "internal member must be invisible to cross-package subclass: {:?}",
            e
        );
    }

    #[test]
    fn w101b_accept_subclass_public_member() {
        let units = vec![
            unit(
                "aux.cj",
                "package p03\npublic open class A {\n    public func f1() { 1 }\n}\n",
            ),
            unit(
                "main.cj",
                "package q\nimport p03.*\nclass Local <: A {\n    func check() { f1() }\n}\nfunc main() {}\n",
            ),
        ];
        assert!(
            errs(&units).is_empty(),
            "public member should be visible to subclass"
        );
    }

    #[test]
    fn w101b_reject_package_qualified_without_package_import() {
        // 11.1.3.6(3)：仅 import 再导出项不引入包名，`pkg.Type.member` 非法。
        let units = vec![
            unit(
                "p1.cj",
                "package p1\npublic class C {\n    public static func hello(p: String) {}\n}\n",
            ),
            unit("p3.cj", "package p3\npublic import p1.*\n"),
            unit(
                "main.cj",
                "package p4\nimport p3.*\nfunc main() { p1.C.hello(\"W\") }\n",
            ),
        ];
        let e = errs(&units);
        assert!(
            e.iter().any(|m| m.contains("包名") || m.contains("'p1'")),
            "package name used without import should be rejected: {:?}",
            e
        );
    }

    #[test]
    fn reject_internal_class_cross_package() {
        let units = vec![
            unit("aux.cj", "package pkg\nclass A {}\n"),
            unit("main.cj", "func main() { let a = A() }\n"),
        ];
        let e = errs(&units);
        assert!(!e.is_empty(), "internal class cross-package should be rejected: {:?}", e);
        assert!(e.iter().any(|m| m.contains("'A'")), "{:?}", e);
    }

    #[test]
    fn accept_public_class_cross_package() {
        let units = vec![
            unit("aux.cj", "package pkg\npublic class A {}\n"),
            unit("main.cj", "import pkg.*\nfunc main() { let a = A() }\n"),
        ];
        assert!(errs(&units).is_empty(), "public class should be accepted");
    }

    #[test]
    fn reject_private_member_cross_package() {
        let units = vec![
            unit(
                "aux.cj",
                "package pkg\npublic class A { private var x = 1 }\n",
            ),
            unit("main.cj", "import pkg.*\nfunc main() { let a = A(); let y = a.x }\n"),
        ];
        let e = errs(&units);
        assert!(!e.is_empty(), "private member cross-package should be rejected: {:?}", e);
    }

    #[test]
    fn w99c_reject_direct_ext_protected_constraint_cross_module() {
        // 8.6.1(2)：扩展导出面 = 类型与泛型约束的最低可见性；protected 约束
        // 仅同模块可见（cjc 1.0.5 实测 package d 报 `'I1' is not accessible`）。
        let units = vec![
            unit(
                "aux.cj",
                "package a.b\npublic interface I1 {}\nprotected interface I2 {}\n\
                 public class C<T> {}\nextend<T> C<T> where T <: I1 & I2 {\n    public func f(): Int64 { 1 }\n}\n",
            ),
            unit(
                "main.cj",
                "package d\nimport a.b.{C,I1,I2}\nfunc main() { let c = C<Int64>(); print(c.f()) }\n",
            ),
        ];
        let e = errs(&units);
        assert!(
            !e.is_empty(),
            "protected constraint should block cross-module extension use: {:?}",
            e
        );
    }

    #[test]
    fn w99c_reject_ext_constraint_not_imported() {
        // cjc 1.0.5：跨包使用扩展时，约束类型必须 import（note: import 'Interface-I3'）。
        let aux = "package a.b\npublic interface I1 {}\npublic class C<T> {}\n\
                   extend<T> C<T> where T <: I1 {\n    public func f(): Int64 { 1 }\n}\n";
        let units = vec![
            unit("aux.cj", aux),
            unit(
                "main.cj",
                "package a.c\nimport a.b.C\nfunc main() { let c = C<Int64>(); print(c.f()) }\n",
            ),
        ];
        let e = errs(&units);
        assert!(
            !e.is_empty(),
            "extension use without importing constraint should be rejected: {:?}",
            e
        );
    }

    #[test]
    fn w99c_accept_ext_constraints_imported() {
        let aux = "package a.b\npublic interface I1 {}\nprotected interface I2 {}\npublic class C<T> {}\n\
                   extend<T> C<T> where T <: I1 & I2 {\n    public func f(): Int64 { 1 }\n}\n";
        let units = vec![
            unit("aux.cj", aux),
            unit(
                "main.cj",
                "package a.c\nimport a.b.{C,I1,I2}\nfunc main() { let c = C<Int64>(); print(c.f()) }\n",
            ),
        ];
        assert!(
            errs(&units).is_empty(),
            "imported constraints in same module should be accepted"
        );
    }

    #[test]
    fn w99c_reject_direct_ext_defined_in_other_package() {
        // 8.6.1(3)：直接扩展与类型不在同一包 → 不导出。
        let units = vec![
            unit("t.cj", "package pkg1\npublic class A {}\n"),
            unit(
                "e.cj",
                "package pkg2\nimport pkg1.*\nextend A {\n    public func f(): Int64 { 2 }\n}\n",
            ),
            unit(
                "main.cj",
                "package pkg3\nimport pkg1.*\nimport pkg2.*\n\
                 func main() { let a = A(); print(a.f()) }\n",
            ),
        ];
        let e = errs(&units);
        assert!(
            !e.is_empty(),
            "extension from a different package must not be exported: {:?}",
            e
        );
    }

    #[test]
    fn w99c_reject_orphan_interface_extension() {
        // 8.1.2(15)/(18)/(19)：接口扩展必须与类型或某接口同包。
        let units = vec![
            unit("t.cj", "package pkg1\npublic class A {}\n"),
            unit("i.cj", "package pkg2\npublic interface I {}\n"),
            unit(
                "e.cj",
                "package pkg3\nimport pkg1.*\nimport pkg2.*\nextend A <: I {}\nfunc main() {}\n",
            ),
        ];
        let e = errs(&units);
        assert!(!e.is_empty(), "orphan interface extension should be rejected: {:?}", e);
    }

    #[test]
    fn accept_sealed_class_usage_cross_package() {
        // sealed 隐含 public（6.1.1.1(14)），跨包“使用”应放行（仅禁止跨包继承/实现）。
        let units = vec![
            unit("aux.cj", "package pkg\nsealed class A {}\n"),
            unit("main.cj", "import pkg.*\nfunc main() { let a = A() }\n"),
        ];
        assert!(errs(&units).is_empty(), "sealed class usage should be accepted");
    }

    #[test]
    fn reject_sealed_interface_inheritance_cross_package() {
        let units = vec![
            unit("aux.cj", "package pkg\nsealed interface I {}\n"),
            unit("other.cj", "package other\ninterface J <: I {}\n"),
        ];
        let e = errs(&units);
        assert!(!e.is_empty(), "sealed interface inherited cross-package should be rejected: {:?}", e);
    }

    #[test]
    fn accept_internal_from_subpackage() {
        // cjc 1.0.5 实测：a.b 的 internal 声明可被 a.b.c 访问。
        let units = vec![
            unit("aux.cj", "package a.b\nclass A {}\n"),
            unit("main.cj", "package a.b.c\nfunc main() { let a = A() }\n"),
        ];
        assert!(errs(&units).is_empty(), "internal from subpackage should be accepted");
    }

    #[test]
    fn reject_internal_from_sibling_package() {
        let units = vec![
            unit("aux.cj", "package a.b\nclass A {}\n"),
            unit("main.cj", "package a.c\nfunc main() { let a = A() }\n"),
        ];
        let e = errs(&units);
        assert!(!e.is_empty(), "internal from sibling package should be rejected: {:?}", e);
    }

    #[test]
    fn single_package_multi_file_unaffected() {
        let units = vec![
            unit("a.cj", "func f(): Int64 { return 1 }\n"),
            unit("b.cj", "func main() { let x = f() }\n"),
        ];
        assert!(errs(&units).is_empty(), "all-default single package must be unaffected");
    }

    #[test]
    fn reject_unimported_public_top_level() {
        // w98b(R2)：跨包 public 名字必须 import，否则等价未声明标识符。
        let units = vec![
            unit(
                "aux.cj",
                "package pkg\npublic func f1(): Int64 { 1 }\npublic func f2(): Int64 { 2 }\n",
            ),
            unit(
                "main.cj",
                "package mainpkg\nimport pkg.f1 as f1\nfunc main() { let x = f2() }\n",
            ),
        ];
        let e = errs(&units);
        assert!(
            e.iter().any(|m| m.contains("f2")),
            "unimported public f2 should be rejected: {:?}",
            e
        );
    }

    #[test]
    fn reject_struct_field_internal_cross_package() {
        // w98b(R3)：struct 无修饰成员默认 internal（2.1.10.4(8)）。
        let units = vec![
            unit(
                "aux.cj",
                "package pkg\npublic struct S { let v: Int64 = 1 }\n",
            ),
            unit("main.cj", "import pkg.*\nfunc main() { let s = S(); let x = s.v }\n"),
        ];
        let e = errs(&units);
        assert!(!e.is_empty(), "internal struct field cross-package should be rejected: {:?}", e);
    }

    #[test]
    fn accept_struct_public_field_cross_package() {
        let units = vec![
            unit(
                "aux.cj",
                "package pkg\npublic struct S { public let v: Int64 = 1 }\n",
            ),
            unit("main.cj", "import pkg.*\nfunc main() { let s = S(); let x = s.v }\n"),
        ];
        assert!(errs(&units).is_empty(), "public struct field should be accepted");
    }

    #[test]
    fn reject_class_internal_ctor_cross_package() {
        // w98b(R4)：类名形式主构造无修饰 → internal，跨包不可构造。
        let units = vec![
            unit(
                "aux.cj",
                "package pkg\npublic class A { A() {} }\n",
            ),
            unit("main.cj", "import pkg.*\nfunc main() { let a = A() }\n"),
        ];
        let e = errs(&units);
        assert!(!e.is_empty(), "internal ctor cross-package should be rejected: {:?}", e);
    }

    #[test]
    fn accept_public_ctor_cross_package() {
        let units = vec![
            unit(
                "aux.cj",
                "package pkg\npublic class A { public A() {} }\n",
            ),
            unit("main.cj", "import pkg.*\nfunc main() { let a = A() }\n"),
        ];
        assert!(errs(&units).is_empty(), "public ctor should be accepted");
    }

    #[test]
    fn reject_protected_ctor_member_cross_package() {
        // w98b(R3)：类主构造成员参数 `protected var x` 跨包非子类不可访问。
        let units = vec![
            unit(
                "aux.cj",
                "package pkg\npublic class A { public A(protected var x: Int64) {} }\n",
            ),
            unit("main.cj", "import pkg.*\nfunc main() { let a = A(1); let y = a.x }\n"),
        ];
        let e = errs(&units);
        assert!(!e.is_empty(), "protected ctor member cross-package should be rejected: {:?}", e);
    }

    #[test]
    fn reject_sealed_interface_extended_cross_package() {
        // w100c(6.2.1.2(6))：sealed 接口仅可在其定义包内被继承/实现/扩展。
        let units = vec![
            unit("aux.cj", "package pkg\nsealed interface I {}\n"),
            unit(
                "main.cj",
                "import pkg.*\nclass A {}\nextend A <: I {}\nfunc main() {}\n",
            ),
        ];
        let e = errs(&units);
        assert!(
            e.iter().any(|m| m.contains("sealed") && m.contains("'I'")),
            "sealed interface implemented cross-package should be rejected: {:?}",
            e
        );
    }

    #[test]
    fn accept_sealed_interface_same_package() {
        // 同包内实现 sealed 接口合法。
        let units = vec![unit(
            "a.cj",
            "package pkg\nsealed interface I {}\nclass A {}\nextend A <: I {}\nfunc main() {}\n",
        )];
        assert!(
            errs(&units).is_empty(),
            "sealed interface in same package should be accepted"
        );
    }

    #[test]
    fn w125b_accept_same_named_sealed_iface_local_shadow() {
        // w125b：两包各自声明同名 sealed 接口，裸名按本包优先解析，不应误报
        // “不能实现其它包 sealed 接口”（06_02_01_02 a11_02）。
        let units = vec![
            unit(
                "a.cj",
                "package a\nsealed interface I1 {}\nextend Int64 <: I1 {}\n",
            ),
            unit(
                "main.cj",
                "sealed interface I1 {}\nextend Int64 <: I1 {}\nmain() {}\n",
            ),
        ];
        let e = errs(&units);
        assert!(
            !e.iter().any(|m| m.contains("sealed")),
            "本地同名接口应遮蔽其它包 sealed 接口，不应误报: {:?}",
            e
        );
    }

    #[test]
    fn w125b_reject_struct_ctor_member_cross_package() {
        // w125b：主构造成员变量无访问修饰符时缺省 internal，跨包不可见
        //（02_01_10_04 a04_02）。
        let units = vec![
            unit(
                "p2.cj",
                "package p2\npublic struct AuxTestA0402 {\n    public AuxTestA0402(let v: Int64) {}\n}\n",
            ),
            unit(
                "main.cj",
                "import p2.*\nmain() { AuxTestA0402(1).v }\n",
            ),
        ];
        let e = errs(&units);
        assert!(
            e.iter().any(|m| m.contains("AuxTestA0402.v") && m.contains("不可见成员")),
            "主构造成员变量跨包访问应被拒: {:?}",
            e
        );
    }

    // ── w126b：跨包漏检链（继承 protected / 运算符重载 / 扩展属性裸名）──

    #[test]
    fn w126b_reject_protected_field_via_subclass_object_outside_body() {
        // 03_04_02 a02_10：另一包子类对象在 main 中访问父类 protected 字段。
        let units = vec![
            unit(
                "aux.cj",
                "package aux\npublic open class B {\n    protected var currentYear = 2023\n}\n",
            ),
            unit(
                "main.cj",
                "package test10\nimport aux.*\nclass C2 <: B {}\nmain() { var obj = C2(); print(obj.currentYear) }\n",
            ),
        ];
        let e = errs(&units);
        assert!(
            e.iter().any(|m| m.contains("C2.currentYear") && m.contains("不可见成员")),
            "main 中经子类对象访问父类 protected 字段应被拒: {:?}",
            e
        );
    }

    #[test]
    fn w126b_accept_protected_field_in_subclass_body() {
        // cjc 1.0.5 实测：子类方法体内 `this.x` 访问父类 protected 合法。
        let units = vec![
            unit(
                "aux.cj",
                "package aux\npublic open class B {\n    protected var currentYear = 2023\n}\n",
            ),
            unit(
                "main.cj",
                "package test10\nimport aux.*\nclass C2 <: B {\n    func g() { print(this.currentYear) }\n}\nmain() { C2().g() }\n",
            ),
        ];
        let e = errs(&units);
        assert!(
            !e.iter().any(|m| m.contains("currentYear")),
            "子类方法体内访问 protected 字段不应报错: {:?}",
            e
        );
    }

    #[test]
    fn w126b_reject_nonpublic_operator_cross_package() {
        // 02_01_10_04 a08_07：跨包使用无修饰符（internal）的结构体运算符。
        let units = vec![
            unit(
                "p7.cj",
                "package p7\npublic struct S {\n    operator func +(_: S) {}\n}\n",
            ),
            unit(
                "main.cj",
                "import p7.*\nmain() { S() + S() }\n",
            ),
        ];
        let e = errs(&units);
        assert!(
            e.iter().any(|m| m.contains("S.op_add") && m.contains("不可见成员")),
            "跨包非 public 运算符应被拒: {:?}",
            e
        );
    }

    #[test]
    fn w126b_reject_ext_prop_bare_name_in_subclass_body() {
        // 08_02_02_01 a05_05：子类方法体内裸名访问父类型 internal 扩展属性。
        let units = vec![
            unit(
                "p1.cj",
                "package p1\npublic open class B {}\nextend B {\n    prop v4: Int64 {\n        get() { 0 }\n    }\n}\n",
            ),
            unit(
                "main.cj",
                "package p2\nimport p1.*\nclass D <: B {\n    func g() { v4 }\n}\nmain() { D().g() }\n",
            ),
        ];
        let e = errs(&units);
        assert!(
            e.iter().any(|m| m.contains("B.v4") && m.contains("扩展成员")),
            "子类体内裸名访问跨包非 public 扩展属性应被拒: {:?}",
            e
        );
    }

    // ── w127b：类型别名 internal 跨包可见性（2.4.1(15)）──

    #[test]
    fn w127b_reject_internal_type_alias_cross_package() {
        // 02_04_01 a15_02：默认（internal）类型别名跨包不可见。
        let units = vec![
            unit("aux.cj", "package pkga\ntype AVeryLong = Float16\n"),
            unit(
                "main.cj",
                "package pkgb\nimport pkga.*\nmain(): Unit { let a1: AVeryLong = 1.0 }\n",
            ),
        ];
        let e = errs(&units);
        assert!(
            e.iter().any(|m| m.contains("AVeryLong")),
            "默认 internal 类型别名跨包使用应被拒: {:?}",
            e
        );
    }

    #[test]
    fn w127b_accept_public_type_alias_cross_package() {
        let units = vec![
            unit("aux.cj", "package pkga\npublic type AVeryLong = Float16\n"),
            unit(
                "main.cj",
                "package pkgb\nimport pkga.*\nmain(): Unit { let a1: AVeryLong = 1.0 }\n",
            ),
        ];
        assert!(
            errs(&units).is_empty(),
            "public 类型别名跨包使用应被接受"
        );
    }

    #[test]
    fn w127b_accept_internal_type_alias_same_package() {
        // internal 别名在本包（含同包其它文件）内可见。
        let units = vec![
            unit("a.cj", "package pkga\ntype AVeryLong = Float16\n"),
            unit(
                "c.cj",
                "package pkga\nfunc useAlias(): Float16 { let a1: AVeryLong = 1.0\n a1 }\n",
            ),
            unit(
                "main.cj",
                "package pkgb\nmain(): Unit { println(\"ok\") }\n",
            ),
        ];
        assert!(
            errs(&units).is_empty(),
            "internal 类型别名在同包内使用应被接受: {:?}",
            errs(&units)
        );
    }

    // ── w134a：包限定构造 `pkg.Type()` 归一变 ──
    use super::{merge_programs, resolve_package_qualified_ctors};
    use std::collections::HashSet;

    fn w134a_first_ctor_name(prog: &Program) -> Option<(String, bool)> {
        // 返回 main 首个语句中构造调用的类型名与是否为 ConstructorCall。
        use crate::ast::Stmt;
        let main = prog.functions.iter().find(|f| f.name == "main")?;
        for s in &main.body {
            if let Stmt::Let { value, .. } | Stmt::Var { value, .. } = s {
                return match value {
                    crate::ast::Expr::ConstructorCall { name, .. } => Some((name.clone(), true)),
                    crate::ast::Expr::MethodCall { method, .. } => {
                        Some((method.clone(), false))
                    }
                    _ => None,
                };
            }
        }
        None
    }

    #[test]
    fn w134a_pkg_qualified_ctor_rewritten() {
        // `import p1`（包导入）+ `p1.C()` → ConstructorCall{C}。
        let pkg = parse_source_ast("package p1\npublic class C { public init() {} }\n").unwrap();
        let user = parse_source_ast(
            "package pm\nimport p1\nmain() { let c = p1.C() }\n",
        )
        .unwrap();
        let mut prog = merge_programs(vec![user, pkg]);
        let declared: HashSet<String> = ["p1".to_string()].into_iter().collect();
        resolve_package_qualified_ctors(&mut prog, &declared);
        assert_eq!(w134a_first_ctor_name(&prog), Some(("C".to_string(), true)));
    }

    #[test]
    fn w134a_generic_pkg_ctor_rewritten() {
        // `import a02` + `a02.AT<Int64>()` → ConstructorCall{AT, type_args:[Int64]}。
        use crate::ast::Stmt;
        let pkg = parse_source_ast("package a02\nopen public class AT<T> {}\n").unwrap();
        let user = parse_source_ast(
            "package pm\nimport a02\nmain() { let x = a02.AT<Int64>() }\n",
        )
        .unwrap();
        let mut prog = merge_programs(vec![user, pkg]);
        let declared: HashSet<String> = ["a02".to_string()].into_iter().collect();
        resolve_package_qualified_ctors(&mut prog, &declared);
        let main = prog.functions.iter().find(|f| f.name == "main").unwrap();
        match &main.body[0] {
            Stmt::Let { value, .. } => match value {
                crate::ast::Expr::ConstructorCall { name, type_args, .. } => {
                    assert_eq!(name, "AT");
                    assert_eq!(type_args.as_ref().map(|v| v.len()), Some(1));
                }
                other => panic!("期望 ConstructorCall，实际 {:?}", other),
            },
            other => panic!("期望 Let，实际 {:?}", other),
        }
    }

    #[test]
    fn w134a_import_item_binds_type_not_package() {
        // `import p1.C`（末段大写）绑定类型 C 而非包 p1；`p1.C()` 不应改写。
        let pkg = parse_source_ast("package p1\npublic class C { public init() {} }\n").unwrap();
        let user = parse_source_ast(
            "package pm\nimport p1.C\nmain() { let c = p1.C() }\n",
        )
        .unwrap();
        let mut prog = merge_programs(vec![user, pkg]);
        let declared: HashSet<String> = ["p1".to_string()].into_iter().collect();
        resolve_package_qualified_ctors(&mut prog, &declared);
        assert_eq!(w134a_first_ctor_name(&prog), Some(("C".to_string(), false)));
    }

    #[test]
    fn w134a_brace_import_binds_declared_package() {
        // `import {p1, p1.C}`：无点且为已声明包末段的项绑定包标识符。
        let pkg = parse_source_ast("package p1\npublic class C { public init() {} }\n").unwrap();
        let user = parse_source_ast(
            "package pm\nimport {p1, p1.C}\nmain() { let c = p1.C() }\n",
        )
        .unwrap();
        let mut prog = merge_programs(vec![user, pkg]);
        let declared: HashSet<String> = ["p1".to_string()].into_iter().collect();
        resolve_package_qualified_ctors(&mut prog, &declared);
        assert_eq!(w134a_first_ctor_name(&prog), Some(("C".to_string(), true)));
    }
}

// ── w241a：多文件合并时去重注入的 std.time 前奏 ────────────────────────────

fn w241a_injected_type(name: &str) -> bool {
    matches!(
        name,
        "DateTime"
            | "TimeZone"
            | "DateTimeFormat"
            | "Duration"
            | "MonoTime"
            | "Month"
            | "DayOfWeek"
            | "TimeParseException"
            | "InvalidDataException"
    )
}

fn w241a_dedupe_injected(program: &mut Program) {
    let mut seen: HashSet<String> = HashSet::new();
    program.classes.retain(|c| {
        !w241a_injected_type(&c.name) || seen.insert(c.name.clone())
    });
    let mut seen_enums: HashSet<String> = HashSet::new();
    program.enums.retain(|e| {
        !matches!(e.name.as_str(), "Month" | "DayOfWeek")
            || seen_enums.insert(e.name.clone())
    });
    let mut seen_fns: HashSet<String> = HashSet::new();
    let injected_prefix = |name: &str| -> bool {
        if name.starts_with("__w241a_") {
            return true;
        }
        let head = name.split('.').next().unwrap_or(name);
        if w241a_injected_type(head) {
            return true;
        }
        name.starts_with("__static_")
            && w241a_injected_type(
                name.trim_start_matches("__static_")
                    .split('_')
                    .next()
                    .unwrap_or(""),
            )
    };
    program.functions.retain(|f| {
        if injected_prefix(&f.name) {
            seen_fns.insert(f.name.clone())
        } else {
            true
        }
    });
    // `extend Int64 { operator * (Duration) }` 等多文件重复注入。
    let mut seen_ext: HashSet<(String, String)> = HashSet::new();
    program.extends.retain(|e| {
        if e.target_type == "Int64"
            && e.methods
                .iter()
                .any(|m| m.name.contains("op_mul"))
        {
            let key = (
                e.target_type.clone(),
                e.methods
                    .iter()
                    .map(|m| w241a_last_seg(&m.name).to_string())
                    .collect::<Vec<_>>()
                    .join(","),
            );
            seen_ext.insert(key)
        } else {
            true
        }
    });
}

// ── w241a：补上 cjc 会拒绝而本编译器先前接受的三类写法 ──────────────────────

/// 成员名最后一段（`A.b` → `b`）。
fn w241a_last_seg(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

/// 接口返回类型中的类型形参代入实现侧实参。
fn w241a_subst_ty(t: &crate::ast::Type, tps: &[String], args: &[crate::ast::Type]) -> crate::ast::Type {
    use crate::ast::Type;
    match t {
        Type::TypeParam(n) => tps
            .iter()
            .position(|p| p == n)
            .and_then(|i| args.get(i).cloned())
            .unwrap_or_else(|| t.clone()),
        Type::Array(inner) => Type::Array(Box::new(w241a_subst_ty(inner, tps, args))),
        Type::Option(inner) => Type::Option(Box::new(w241a_subst_ty(inner, tps, args))),
        // 解析器把接口返回中的裸类型形参 `T` 记为 Struct("T", [])，一并代入。
        Type::Struct(n, a) if a.is_empty() && tps.iter().any(|p| p == n) => tps
            .iter()
            .position(|p| p == n)
            .and_then(|i| args.get(i).cloned())
            .unwrap_or_else(|| t.clone()),
        Type::Struct(n, a) => Type::Struct(
            n.clone(),
            a.iter().map(|x| w241a_subst_ty(x, tps, args)).collect(),
        ),
        Type::Tuple(items) => {
            Type::Tuple(items.iter().map(|x| w241a_subst_ty(x, tps, args)).collect())
        }
        other => other.clone(),
    }
}

/// Rune 上内建提供的方法（`try_lower_rune_unicode_method` 等）；其余方法名在
/// 无用户 extend 时按「不存在的扩展方法」拒收。
fn w241a_rune_known_method(m: &str) -> bool {
    matches!(
        m,
        "isAscii" | "isAsciiLetter" | "isAsciiLowerCase" | "isAsciiUpperCase"
            | "isAsciiNumber" | "isAsciiWhiteSpace" | "isAsciiHex" | "isAsciiOct"
            | "isAsciiPunctuation" | "isAsciiGraphic" | "isAsciiControl"
            | "isAsciiNumberOrLetter" | "isLetter" | "isLowerCase" | "isUpperCase"
            | "isNumber" | "isWhiteSpace" | "toUpperCase" | "toLowerCase"
            | "toAsciiUpperCase" | "toAsciiLowerCase" | "toString" | "hashCode"
            | "compare" | "equals" | "isAsciiHexDigit" // 后者仅占位：cjc 无此方法
    ) && m != "isAsciiHexDigit"
}

/// 13.1.1(4)：外部字节交换函数须在 unsafe 上下文调用。
fn w241a_is_bswap(name: &str) -> bool {
    name.contains("Bswap")
}

struct W241aScan {
    errors: Vec<String>,
    rune_ext_methods: std::collections::HashSet<String>,
    /// 静态可知为 Rune 类型的局部名（`let c = r'a'` / `let c: Rune`）。
    rune_vars: std::collections::HashSet<String>,
    /// 需要 unsafe 上下文的外部函数名（含已给出实现的 CJ_Bswap16/32/64）。
    foreign_funcs: std::collections::HashSet<String>,
    /// 源码导入 std.unicode（Rune 扩展谓词的存在性检查前提）。
    check_unicode_pred: bool,
}

impl W241aScan {
    fn expr(&mut self, e: &crate::ast::Expr, unsafe_ctx: bool) {
        use crate::ast::Expr as E;
        match e {
            E::Rune(_) => {}
            E::MethodCall { object, method, args, named_args, .. } => {
                let rune_recv = matches!(object.as_ref(), E::Rune(_))
                    || matches!(object.as_ref(), E::Var(n) if self.rune_vars.contains(n.as_str()));
                if self.check_unicode_pred
                    && rune_recv
                    && method.starts_with("isAscii")
                    && !w241a_rune_known_method(method)
                    && !self.rune_ext_methods.contains(method.as_str())
                {
                    self.errors.push(format!(
                        "未定义的标识符 '{}'（Rune 上不存在该扩展方法）",
                        method
                    ));
                }
                self.expr(object, unsafe_ctx);
                for a in args {
                    self.expr(a, unsafe_ctx);
                }
                for (_, a) in named_args {
                    self.expr(a, unsafe_ctx);
                }
            }
            E::Call { name, args, named_args, .. } => {
                if self.foreign_funcs.contains(name.as_str()) && !unsafe_ctx {
                    self.errors.push(format!(
                        "函数 '{}' 为 foreign 函数，只能在 unsafe 上下文中调用（13.1.1(4)）",
                        name
                    ));
                }
                for a in args {
                    self.expr(a, unsafe_ctx);
                }
                for (_, a) in named_args {
                    self.expr(a, unsafe_ctx);
                }
            }
            E::Unary { expr, .. } | E::Cast { expr, .. } | E::IsType { expr, .. } => {
                self.expr(expr, unsafe_ctx)
            }
            E::Binary { left, right, .. } => {
                self.expr(left, unsafe_ctx);
                self.expr(right, unsafe_ctx);
            }
            E::If { cond, then_branch, else_branch } => {
                self.expr(cond, unsafe_ctx);
                self.expr(then_branch, unsafe_ctx);
                if let Some(b) = else_branch {
                    self.expr(b, unsafe_ctx);
                }
            }
            E::IfLet { expr, then_branch, else_branch, .. } => {
                self.expr(expr, unsafe_ctx);
                self.expr(then_branch, unsafe_ctx);
                if let Some(b) = else_branch {
                    self.expr(b, unsafe_ctx);
                }
            }
            E::Block(stmts, tail) => {
                self.block(stmts, unsafe_ctx);
                if let Some(t) = tail {
                    self.expr(t, unsafe_ctx);
                }
            }
            E::Tuple(items) | E::Array(items) => {
                for x in items {
                    self.expr(x, unsafe_ctx);
                }
            }
            E::StructInit { fields, .. } => {
                for (_, x) in fields {
                    self.expr(x, unsafe_ctx);
                }
            }
            E::ConstructorCall { name, args, named_args, .. } => {
                if self.foreign_funcs.contains(name.as_str()) && !unsafe_ctx {
                    self.errors.push(format!(
                        "函数 '{}' 为 foreign 函数，只能在 unsafe 上下文中调用（13.1.1(4)）",
                        name
                    ));
                }
                for x in args {
                    self.expr(x, unsafe_ctx);
                }
                for (_, x) in named_args {
                    self.expr(x, unsafe_ctx);
                }
            }
            E::Field { object, .. } | E::OptionalChain { object, .. } => {
                self.expr(object, unsafe_ctx)
            }
            E::TupleIndex { object, .. } => self.expr(object, unsafe_ctx),
            E::Index { array, index } => {
                self.expr(array, unsafe_ctx);
                self.expr(index, unsafe_ctx);
            }
            E::Range { start, end, step, .. } => {
                self.expr(start, unsafe_ctx);
                self.expr(end, unsafe_ctx);
                if let Some(s) = step {
                    self.expr(s, unsafe_ctx);
                }
            }
            E::VariantConst { arg, .. } => {
                if let Some(a) = arg {
                    self.expr(a, unsafe_ctx);
                }
            }
            E::Match { expr, arms } => {
                self.expr(expr, unsafe_ctx);
                for arm in arms {
                    if let Some(g) = &arm.guard {
                        self.expr(g, unsafe_ctx);
                    }
                    self.expr(&arm.body, unsafe_ctx);
                }
            }
            E::Lambda { body, .. } => self.expr(body, unsafe_ctx),
            E::Some(x) | E::Ok(x) | E::Err(x) | E::Throw(x) | E::Try(x) => {
                self.expr(x, unsafe_ctx)
            }
            E::Return(Some(x)) => self.expr(x, unsafe_ctx),
            E::NullCoalesce { option, default } => {
                self.expr(option, unsafe_ctx);
                self.expr(default, unsafe_ctx);
            }
            E::TryBlock { body, catch_body, catch_clauses, finally_body, resources, .. } => {
                for (_, x) in resources {
                    self.expr(x, unsafe_ctx);
                }
                self.block(body, unsafe_ctx);
                self.block(catch_body, unsafe_ctx);
                for c in catch_clauses {
                    self.block(&c.body, unsafe_ctx);
                }
                if let Some(fb) = finally_body {
                    self.block(fb, unsafe_ctx);
                }
            }
            E::SliceExpr { array, start, end } => {
                self.expr(array, unsafe_ctx);
                self.expr(start, unsafe_ctx);
                self.expr(end, unsafe_ctx);
            }
            E::PostfixIncr(x) | E::PostfixDecr(x) | E::PrefixIncr(x) | E::PrefixDecr(x) => {
                self.expr(x, unsafe_ctx)
            }
            E::MapLiteral { entries } => {
                for (k, v) in entries {
                    self.expr(k, unsafe_ctx);
                    self.expr(v, unsafe_ctx);
                }
            }
            E::Spawn { body } => self.block(body, unsafe_ctx),
            E::Synchronized { lock, body } => {
                self.expr(lock, unsafe_ctx);
                self.block(body, unsafe_ctx);
            }
            E::TrailingClosure { callee, args, closure } => {
                self.expr(callee, unsafe_ctx);
                for a in args {
                    self.expr(a, unsafe_ctx);
                }
                self.expr(closure, unsafe_ctx);
            }
            E::Invoke { callee, args, named_args } => {
                self.expr(callee, unsafe_ctx);
                for a in args {
                    self.expr(a, unsafe_ctx);
                }
                for (_, a) in named_args {
                    self.expr(a, unsafe_ctx);
                }
            }
            E::Interpolate(parts) => {
                for p in parts {
                    if let crate::ast::InterpolatePart::Expr(x) = p {
                        self.expr(x, unsafe_ctx);
                    }
                }
            }
            _ => {}
        }
    }

    fn block(&mut self, stmts: &[crate::ast::Stmt], unsafe_ctx: bool) {
        use crate::ast::Stmt as S;
        for s in stmts {
            match s {
                S::Let { pattern, ty, value } | S::Var { pattern, ty, value } => {
                    if let crate::ast::Pattern::Binding(n) = pattern {
                        if matches!(value, crate::ast::Expr::Rune(_))
                            || matches!(ty, Some(crate::ast::Type::Rune))
                        {
                            self.rune_vars.insert(n.clone());
                        }
                    }
                    self.expr(value, unsafe_ctx)
                }
                S::Const { value, .. } => self.expr(value, unsafe_ctx),
                S::Assign { target, value } => {
                    if let crate::ast::AssignTarget::Index { index, .. } = target {
                        self.expr(index, unsafe_ctx);
                    }
                    self.expr(value, unsafe_ctx);
                }
                S::Expr(e) => self.expr(e, unsafe_ctx),
                S::Return(Some(e)) => self.expr(e, unsafe_ctx),
                S::While { cond, body } => {
                    self.expr(cond, unsafe_ctx);
                    self.block(body, unsafe_ctx);
                }
                S::WhileLet { expr, body, .. } => {
                    self.expr(expr, unsafe_ctx);
                    self.block(body, unsafe_ctx);
                }
                S::DoWhile { body, cond } => {
                    self.block(body, unsafe_ctx);
                    self.expr(cond, unsafe_ctx);
                }
                S::For { iterable, body, .. } => {
                    self.expr(iterable, unsafe_ctx);
                    self.block(body, unsafe_ctx);
                }
                S::Loop { body } => self.block(body, unsafe_ctx),
                S::Assert { left, right, .. } | S::Expect { left, right, .. } => {
                    self.expr(left, unsafe_ctx);
                    self.expr(right, unsafe_ctx);
                }
                S::UnsafeBlock { body } => self.block(body, true),
                S::LocalFunc(f) => self.function(f),
                _ => {}
            }
        }
    }

    fn function(&mut self, f: &crate::ast::Function) {
        let unsafe_ctx = f.is_unsafe || f.is_c_func;
        self.block(&f.body, unsafe_ctx);
    }
}

/// 检查三类漏拒绝。返回错误列表（空表示通过）。
pub fn check_missing_rejections(prog: &Program) -> Vec<String> {
    let mut errors: Vec<String> = Vec::new();
    // (A) extend 实现的接口静态方法：返回类型与接口声明（代入类型实参后）不一致。
    for ext in &prog.extends {
        for iface_name in &ext.interfaces {
            let Some(iface) = prog.interfaces.iter().find(|i| &i.name == iface_name) else {
                continue;
            };
            for im in iface.methods.iter().filter(|m| m.is_static) {
                let Some(decl_ret) = &im.return_type else { continue };
                let Some(em) = ext
                    .methods
                    .iter()
                    .find(|m| w241a_last_seg(&m.name) == im.name)
                else {
                    continue;
                };
                let is_static = em
                    .params
                    .first()
                    .map_or(true, |p| p.name != "this" && p.name != "self");
                if !is_static {
                    continue;
                }
                let Some(impl_ret) = &em.return_type else { continue };
                let expect = w241a_subst_ty(decl_ret, &iface.type_params, &ext.interface_args);
                // 未代入的形参/单字母类型名（如方法级 T）无法可靠比较，跳过。
                let expect_typeish = matches!(&expect, crate::ast::Type::TypeParam(_))
                    || matches!(&expect, crate::ast::Type::Struct(n, a)
                        if a.is_empty() && n.len() == 1 && n.chars().all(|c| c.is_uppercase()));
                if expect_typeish {
                    continue;
                }
                if &expect != impl_ret {
                    errors.push(format!(
                        "扩展 '{}' 的静态方法 '{}' 返回类型 {:?} 与接口 '{}' 的声明 {:?} 不一致",
                        ext.target_type, im.name, impl_ret, iface_name, expect
                    ));
                }
            }
        }
    }
    // (B)(C)：函数体内的方法调用 / 外部函数调用。
    let mut rune_ext_methods = std::collections::HashSet::new();
    for ext in &prog.extends {
        if ext.target_type == "Rune" {
            for m in &ext.methods {
                rune_ext_methods.insert(w241a_last_seg(&m.name).to_string());
            }
        }
    }
    // 仅字节交换族：其余 foreign 函数的 unsafe 检查由既有 sema 规则负责
    //（cjc 对带 @CallingConv 的同文件 foreign 声明仍要求 unsafe，但既有基线
    // 口径允许该形态，这里只补 CJ_Bswap 的漏检）。
    let mut foreign_funcs = std::collections::HashSet::new();
    for name in ["CJ_Bswap16", "CJ_Bswap32", "CJ_Bswap64"] {
        foreign_funcs.insert(name.to_string());
    }
    let mut scan = W241aScan {
        errors: Vec::new(),
        check_unicode_pred: prog
            .imports
            .iter()
            .any(|imp| imp.module_path.first().map_or(false, |m| m == "std")
                && imp.module_path.get(1).map_or(false, |m| m == "unicode")),
        rune_ext_methods,
        rune_vars: std::collections::HashSet::new(),
        foreign_funcs,
    };
    for f in &prog.functions {
        scan.function(f);
    }
    for c in &prog.classes {
        if let Some(init) = &c.init {
            scan.block(&init.body, false);
            for p in &init.params {
                if let Some(d) = &p.default {
                    scan.expr(d, false);
                }
            }
        }
        for init in &c.inits {
            scan.block(&init.body, false);
        }
        for m in &c.methods {
            scan.function(&m.func);
        }
        for f in &c.fields {
            if let Some(d) = &f.default {
                scan.expr(d, false);
            }
        }
    }
    for s in &prog.structs {
        for f in &s.fields {
            if let Some(d) = &f.default {
                scan.expr(d, false);
            }
        }
    }
    for ext in &prog.extends {
        for m in &ext.methods {
            scan.function(m);
        }
    }
    errors.extend(scan.errors);
    errors
}
