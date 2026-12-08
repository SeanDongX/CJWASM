//! 实验性**编译期宏执行骨架**（阶段 B1，`--macro-eval`）。
//!
//! 背景见 `.compat-run/w191a_macro_eval.md` §4 与 `.compat-run/w193a_macro_b1.md`：
//! 长期方向是「宏包编译为 wasm，编译器进程在编译期加载并调用宏入口」。
//! 本模块只打通链路，范围限定为**纯 `quote(...)` + `$param` 插值**的宏——
//! 与文本展开器已经支持的形态等价，用来做 A/B 双跑对照。
//!
//! ## 执行方式（B1）
//!
//! 1. `parser/macro.rs` 把一个 `MacroBody::Template` 下沉为一段可执行仓颉程序
//!    （见 `build_eval_program`）：`Tokens` 以自身 token 文本表示，quote 模板
//!    被下沉为若干字符串字面量与形参 token 文本的拼接；`main()` 以
//!    `<字节长度>\n<原文>` 协议打印结果。
//! 2. 本模块用**当前编译器自身**（`current_exe`）把该程序编译为 wasm。
//! 3. 用 PATH 上的 `wasmtime` 可执行文件运行 wasm（`--invoke main`），
//!    捕获 stdout 并按长度前缀协议取回结果文本。
//! 4. 结果文本重新做词法（`Tokens::parse`）后交回现有展开流程。
//!
//! 该路径**不新增 Cargo 依赖**：执行宿主是外部 `wasmtime`，传参/回传都走
//! 进程边界（B1 采用「编译期实参绑定 + stdout 文本回传」，等价于把调用点
//! 实参内联进宏入口；B2 再换成线性内存 ABI，见下）。
//!
//! ## 线性内存 ABI 设计（B2 目标，B1 预留）
//!
//! wasm 线性内存中的词法单元按如下定长头 + 变长体表示：
//!
//! ```text
//! Tokens := u32 token_count
//!           token_count × Token
//! Token  := u8  kind      // TokenKind 编号（Ident/Number/String/Punct/Keyword/Other）
//!           u32 text_len  // UTF-8 字节数
//!           u8[text_len] text
//! ```
//!
//! 宏入口约定 `(i32 input_ptr, i32 input_len) -> i64`，返回值高 32 位为输出
//! `ptr`、低 32 位为输出 `len`；宿主把输入 Tokens 写进线性内存、调用入口、
//! 再按同一格式读回输出。B1 的 CLI `wasmtime` 无法读写线性内存，因此先用
//! 「源码绑定实参 + stdout 回传」的过渡形式；接口语义（输入 Tokens → 输出
//! Tokens）完全一致，替换 transport 不改变调用约定。

use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// 实验开关：仅当 CLI 传入 `--macro-eval` 且 wasmtime 可用时置真。
static ENABLED: AtomicBool = AtomicBool::new(false);
/// w194a：默认路径的自动模式——CLI 未显式传开关时，若 wasmtime 可用，则对
/// **文本展开无法处理**的宏体（`MacroBody::Eval`）走执行路径；PATH 上没有
/// wasmtime 时保持原来的行为（不展开）。模板类宏体仍只在显式开关下走执行路径，
/// 因此默认路径下既有探针/基准的输出逐字节不变。
static AUTO: AtomicBool = AtomicBool::new(false);
/// 默认模式是否已探测过 wasmtime（只探测一次）。
static AUTO_PROBED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
/// w194a：CLI 主流程允许默认自动模式（库的直接调用者——如单测——不置位，
/// 因此库级默认行为保持原样；只有命令行默认编译才会对不可静态展开的宏体求值）。
static AUTO_ALLOWED: AtomicBool = AtomicBool::new(false);
/// 基础设施不可用（wasmtime 缺失 / 子进程无法启动）后永久关闭，回退文本展开。
static BROKEN: AtomicBool = AtomicBool::new(false);
/// 诊断信息只打印一次，避免逐宏刷屏。
static REPORTED: AtomicBool = AtomicBool::new(false);
/// 临时工程目录去重计数。
static TEMP_SEQ: AtomicUsize = AtomicUsize::new(0);

/// 执行路径是否启用（默认路径下由于 AUTO 可能为真，但模板宏体不受影响）。
pub fn enabled() -> bool {
    (ENABLED.load(Ordering::Relaxed)
        || (AUTO_ALLOWED.load(Ordering::Relaxed) && AUTO.load(Ordering::Relaxed)))
        && !BROKEN.load(Ordering::Relaxed)
}

/// 是否由 `--macro-eval` 显式强制（模板宏体也走执行路径）。
pub fn forced() -> bool {
    ENABLED.load(Ordering::Relaxed) && !BROKEN.load(Ordering::Relaxed)
}

/// CLI 主流程调用：允许默认自动模式（不探测 wasmtime，代价为零）。
pub fn allow_auto() {
    AUTO_ALLOWED.store(true, Ordering::Relaxed);
}

/// w194a：默认路径的自动模式。只在第一次真正需要执行宏体时探测 wasmtime；
/// 可用则允许 `MacroBody::Eval`（文本展开无法处理的宏体）走执行路径。
///
/// 返回是否可用。wasmtime 不在 PATH、或库调用者未允许自动模式时返回 false，
/// 调用方保持原有文本行为。
pub fn enable_auto() -> bool {
    if !AUTO_ALLOWED.load(Ordering::Relaxed) {
        return false;
    }
    let ok = *AUTO_PROBED.get_or_init(wasmtime_available);
    if ok {
        AUTO.store(true, Ordering::Relaxed);
    }
    ok
}

/// `--macro-eval` 的处理入口：探测 wasmtime，可用则打开实验路径。
///
/// 返回是否真正启用。wasmtime 不在 PATH 时打印「不可用」并保持文本展开。
pub fn enable_from_cli() -> bool {
    if !wasmtime_available() {
        eprintln!(
            "[--macro-eval] 不可用：PATH 上未找到可执行的 wasmtime；回退文本展开（默认路径）。"
        );
        return false;
    }
    ENABLED.store(true, Ordering::Relaxed);
    eprintln!("[--macro-eval] 实验性编译期宏执行路径已启用（宿主: wasmtime）。");
    true
}

/// `wasmtime --version` 是否可执行。
pub fn wasmtime_available() -> bool {
    Command::new("wasmtime")
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn warn_once(msg: &str) {
    if !REPORTED.swap(true, Ordering::Relaxed) {
        eprintln!("[--macro-eval] {}", msg);
    }
}

// ── 最小 std.ast 接口的宿主表示 ────────────────────────────────────────────

/// 最小 token 种类（对应 `std.ast.TokenKind` 的可用子集）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenKind {
    Ident,
    Number,
    String,
    Punct,
    Keyword,
    Other,
}

impl TokenKind {
    /// 线性内存 ABI 中的 kind 编号（B2 起使用）。
    pub fn abi_code(self) -> u8 {
        match self {
            TokenKind::Ident => 0,
            TokenKind::Number => 1,
            TokenKind::String => 2,
            TokenKind::Punct => 3,
            TokenKind::Keyword => 4,
            TokenKind::Other => 5,
        }
    }
}

/// 一个词法单元：种类 + 原文（含引号等源码拼写）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub text: String,
}

/// 词法单元序列：`tokens` 为结构化视图，`text` 为拼回源码的原文。
///
/// B1 的宏体只有 quote 模板与参数整体拼接，`text` 是唯一参与展开的字段；
/// `tokens` 提供 `TokenKind` 视图，供 B2 的 Tokens 运算（`.size`/`[i]`）
/// 与宿主合法性校验使用。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tokens {
    pub tokens: Vec<Token>,
    pub text: String,
}

impl Tokens {
    /// 用现有词法器解析 token 文本；词法失败返回 `None`。
    pub fn parse(text: &str) -> Option<Tokens> {
        let lexer = crate::lexer::Lexer::new(text);
        let raw: Vec<(usize, crate::lexer::Token, usize)> =
            lexer.collect::<Result<Vec<_>, _>>().ok()?;
        let tokens = raw
            .iter()
            .map(|(s, t, e)| {
                let tok_text = text.get(*s..*e).unwrap_or("").to_string();
                Token {
                    kind: token_kind(t, &tok_text),
                    text: tok_text,
                }
            })
            .collect();
        Some(Tokens {
            tokens,
            text: text.to_string(),
        })
    }
}

/// `std.ast.TokenKind` 中**有固定默认文本**的种类名到源码拼写的对照
/// （取自官方文档 `tokenkind_type.md` 的枚举注释）。返回 `None` 表示该种类
/// 没有默认文本（如 IDENTIFIER/INTEGER_LITERAL 必须显式提供文本）或名称未知；
/// 调用方据此拒绝执行（回退文本展开），绝不猜测。
pub fn token_kind_default_text(name: &str) -> Option<&'static str> {
    let text = match name {
        "DOT" => ".",
        "COMMA" => ",",
        "LPAREN" => "(",
        "RPAREN" => ")",
        "LSQUARE" => "[",
        "RSQUARE" => "]",
        "LCURL" => "{",
        "RCURL" => "}",
        "EXP" => "**",
        "MUL" => "*",
        "MOD" => "%",
        "DIV" => "/",
        "ADD" => "+",
        "SUB" => "-",
        "INCR" => "++",
        "DECR" => "--",
        "AND" => "&&",
        "OR" => "||",
        "COALESCING" => "??",
        "PIPELINE" => "|>",
        "COMPOSITION" => "~>",
        "NOT" => "!",
        "BITAND" => "&",
        "BITOR" => "|",
        "BITXOR" => "^",
        "BITNOT" => "~",
        "LSHIFT" => "<<",
        "RSHIFT" => ">>",
        "COLON" => ":",
        "SEMI" => ";",
        "ASSIGN" => "=",
        "ADD_ASSIGN" => "+=",
        "SUB_ASSIGN" => "-=",
        "MUL_ASSIGN" => "*=",
        "EXP_ASSIGN" => "**=",
        "DIV_ASSIGN" => "/=",
        "MOD_ASSIGN" => "%=",
        "AND_ASSIGN" => "&&=",
        "OR_ASSIGN" => "||=",
        "BITAND_ASSIGN" => "&=",
        "BITOR_ASSIGN" => "|=",
        "BITXOR_ASSIGN" => "^=",
        "LSHIFT_ASSIGN" => "<<=",
        "RSHIFT_ASSIGN" => ">>=",
        "ARROW" => "->",
        "BACKARROW" => "<-",
        "DOUBLE_ARROW" => "=>",
        "RANGEOP" => "..",
        "CLOSEDRANGEOP" => "..=",
        "ELLIPSIS" => "...",
        "HASH" => "#",
        "AT" => "@",
        "QUEST" => "?",
        "LT" => "<",
        "GT" => ">",
        "LE" => "<=",
        "GE" => ">=",
        "IS" => "is",
        "AS" => "as",
        "NOTEQ" => "!=",
        "EQUAL" => "==",
        "WILDCARD" => "_",
        "INT8" => "Int8",
        "INT16" => "Int16",
        "INT32" => "Int32",
        "INT64" => "Int64",
        "INTNATIVE" => "IntNative",
        "UINT8" => "UInt8",
        "UINT16" => "UInt16",
        "UINT32" => "UInt32",
        "UINT64" => "UInt64",
        "UINTNATIVE" => "UIntNative",
        "FLOAT16" => "Float16",
        "FLOAT32" => "Float32",
        "FLOAT64" => "Float64",
        "RUNE" => "Rune",
        "BOOLEAN" => "Bool",
        "NOTHING" => "Nothing",
        "UNIT" => "Unit",
        "UNIT_LITERAL" => "()",
        "STRUCT" => "struct",
        "ENUM" => "enum",
        "VARRAY" => "VArray",
        "THISTYPE" => "This",
        "PACKAGE" => "package",
        "IMPORT" => "import",
        "CLASS" => "class",
        "INTERFACE" => "interface",
        "FUNC" => "func",
        "MACRO" => "macro",
        "QUOTE" => "quote",
        "DOLLAR" => "$",
        "LET" => "let",
        "VAR" => "var",
        "CONST" => "const",
        "TYPE" => "type",
        "INIT" => "init",
        "THIS" => "this",
        "SUPER" => "super",
        "IF" => "if",
        "ELSE" => "else",
        "CASE" => "case",
        "TRY" => "try",
        "CATCH" => "catch",
        "FINALLY" => "finally",
        "FOR" => "for",
        "DO" => "do",
        "WHILE" => "while",
        "THROW" => "throw",
        "RETURN" => "return",
        "CONTINUE" => "continue",
        "BREAK" => "break",
        "IN" => "in",
        "NOT_IN" => "!in",
        "MATCH" => "match",
        "WHERE" => "where",
        "EXTEND" => "extend",
        "WITH" => "with",
        "PROP" => "prop",
        "STATIC" => "static",
        "PUBLIC" => "public",
        "PRIVATE" => "private",
        "INTERNAL" => "internal",
        "PROTECTED" => "protected",
        "OVERRIDE" => "override",
        "REDEF" => "redef",
        "ABSTRACT" => "abstract",
        "SEALED" => "sealed",
        "OPEN" => "open",
        "FOREIGN" => "foreign",
        "INOUT" => "inout",
        "MUT" => "mut",
        "UNSAFE" => "unsafe",
        "OPERATOR" => "operator",
        "SPAWN" => "spawn",
        "SYNCHRONIZED" => "synchronized",
        "UPPERBOUND" => "<:",
        "MAIN" => "main",
        "HANDLE" => "handle",
        "PERFORM" => "perform",
        "RESUME" => "resume",
        "THROWING" => "throwing",
        "DOUBLE_COLON" => "::",
        // 无固定默认文本的种类（必须显式提供）以及未知名称。
        _ => return None,
    };
    Some(text)
}

fn token_kind(t: &crate::lexer::Token, text: &str) -> TokenKind {
    use crate::lexer::Token as T;
    match t {
        T::Ident(_) => TokenKind::Ident,
        T::Integer(_)
        | T::IntegerRadix(_)
        | T::IntegerSuffixed(_)
        | T::Float(_)
        | T::Float64Suffix(_)
        | T::Float32(_) => TokenKind::Number,
        T::StringLit(_) | T::MultiLineStringLit(_) | T::BacktickStringLit(_) => TokenKind::String,
        T::CharLit(_) | T::RuneLit(_) => TokenKind::String,
        T::HashRawStringLit(_) => TokenKind::String,
        // 关键字/类型名以字母开头（不含下划线形 `_`），其余标点归 Punct。
        _ => {
            let first = text.chars().next();
            match first {
                Some(c) if c.is_alphabetic() => TokenKind::Keyword,
                Some(_) => TokenKind::Punct,
                None => TokenKind::Other,
            }
        }
    }
}

// ── 生成程序 → wasm → 运行 ────────────────────────────────────────────────

/// 把仓颉源码字符串编码为双引号字面量（转义 `\ " \n \r \t` 与控制字符）。
///
/// 生成的程序由本编译器编译，`$` 在 cjwasm 的普通字符串里是普通字符，
/// 因此不转义（转义反而会引入非法序列）。
pub fn cj_string_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{{{:X}}}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// 编译并运行一段生成程序，返回其按 `<len>\n<bytes>` 协议打印的结果文本。
///
/// 任何基础设施失败都返回 `None`（调用方回退到文本展开）；wasmtime 缺失或
/// 子进程无法启动会永久关闭实验路径。
pub fn run_program(src: &str) -> Option<String> {
    if !enabled() {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    let dir = std::env::temp_dir().join(format!(
        "cjwasm_macro_eval_{}_{}",
        std::process::id(),
        TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    if std::fs::create_dir_all(&dir).is_err() {
        return None;
    }
    let cj = dir.join("macro_eval.cj");
    let wasm = dir.join("macro_eval.wasm");
    let result = (|| -> Option<String> {
        let mut f = std::fs::File::create(&cj).ok()?;
        f.write_all(src.as_bytes()).ok()?;
        drop(f);

        let compile = Command::new(&exe)
            .arg(&cj)
            .arg("-o")
            .arg(&wasm)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output();
        let compile = match compile {
            Ok(o) => o,
            Err(e) => {
                warn_once(&format!("无法启动编译器子进程（{}）；回退文本展开。", e));
                BROKEN.store(true, Ordering::Relaxed);
                return None;
            }
        };
        if !compile.status.success() || !wasm.exists() {
            warn_once("宏入口程序编译失败；本次回退文本展开。");
            return None;
        }

        let run = match Command::new("wasmtime")
            .arg("run")
            .arg("--invoke")
            .arg("main")
            .arg(&wasm)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
        {
            Ok(o) => o,
            Err(e) => {
                warn_once(&format!("无法启动 wasmtime（{}）；回退文本展开。", e));
                BROKEN.store(true, Ordering::Relaxed);
                return None;
            }
        };
        if !run.status.success() {
            warn_once("宏入口 wasm 执行失败；本次回退文本展开。");
            return None;
        }
        parse_len_prefixed(&run.stdout)
    })();
    let _ = std::fs::remove_dir_all(&dir);
    if std::env::var_os("CJWASM_MACRO_EVAL_VERBOSE").is_some() {
        if let Some(out) = &result {
            eprintln!(
                "[--macro-eval] wasm 宏入口执行完成：输出 {} 字节",
                out.len()
            );
        }
    }
    result
}

/// 解析 `<十进制字节长度>\n<恰好该长度的 UTF-8 字节>` 协议。
///
/// w198a：宏体自身可能在结果之前 `print(...)`（官方语义为编译期日志），这些
/// 输出与协议共用 stdout。严格的前缀解析失败时，从**最后一个**满足「纯十进制
/// 行 + 其后恰好该长度字节」的位置取结果（生成程序的 `main` 最后才打印结果，
/// 因此这样能跳过任意前置日志）。
pub fn parse_len_prefixed(stdout: &[u8]) -> Option<String> {
    if let Some(Some(v)) = parse_len_prefixed_at(stdout, 0) {
        return Some(v);
    }
    let mut last: Option<String> = None;
    for (i, b) in stdout.iter().enumerate() {
        if *b == b'\n' {
            if let Some(Some(v)) = parse_len_prefixed_at(stdout, i + 1) {
                last = Some(v);
            }
        }
    }
    last
}

/// 从 `start` 位置按协议解析（`start` 为长度行的起点）。
fn parse_len_prefixed_at(stdout: &[u8], start: usize) -> Option<Option<String>> {
    let nl_rel = stdout.get(start..)?.iter().position(|b| *b == b'\n')?;
    let nl = start + nl_rel;
    let len: usize = std::str::from_utf8(&stdout[start..nl]).ok()?.trim().parse().ok()?;
    let body = stdout.get(nl + 1..nl + 1 + len)?;
    if body.len() != len {
        return Some(None);
    }
    Some(String::from_utf8(body.to_vec()).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_string_literals() {
        assert_eq!(cj_string_literal("abc"), "\"abc\"");
        assert_eq!(cj_string_literal("a\"b\\c"), "\"a\\\"b\\\\c\"");
        assert_eq!(cj_string_literal("x\ny\tz"), "\"x\\ny\\tz\"");
        assert_eq!(cj_string_literal("\u{1}"), "\"\\u{1}\"");
        // `$` 在 cjwasm 普通字符串中不是插值起始，保持原样。
        assert_eq!(cj_string_literal("$x"), "\"$x\"");
    }

    #[test]
    fn parses_len_prefixed_stdout() {
        let mut buf = b"3\nabc".to_vec();
        assert_eq!(parse_len_prefixed(&buf).as_deref(), Some("abc"));
        // 结果可含换行/UTF-8，按长度截取而非按行。
        buf = "4\nä\nb".as_bytes().to_vec();
        assert_eq!(parse_len_prefixed(&buf).as_deref(), Some("ä\nb"));
        assert_eq!(parse_len_prefixed(b"9\nshort"), None);
        assert_eq!(parse_len_prefixed(b"abc"), None);
    }

    #[test]
    fn token_kind_default_texts_from_docs() {
        // 固定拼写的种类。
        assert_eq!(token_kind_default_text("ADD"), Some("+"));
        assert_eq!(token_kind_default_text("SUB"), Some("-"));
        assert_eq!(token_kind_default_text("EQUAL"), Some("=="));
        assert_eq!(token_kind_default_text("PIPELINE"), Some("|>"));
        assert_eq!(token_kind_default_text("RETURN"), Some("return"));
        assert_eq!(token_kind_default_text("UNIT_LITERAL"), Some("()"));
        // 无默认文本 / 未知：如实返回 None（调用方拒绝执行）。
        assert_eq!(token_kind_default_text("INTEGER_LITERAL"), None);
        assert_eq!(token_kind_default_text("IDENTIFIER"), None);
        assert_eq!(token_kind_default_text("NOT_A_KIND"), None);
    }

    #[test]
    fn tokens_parse_exposes_kinds() {
        let t = Tokens::parse("var x = 1 + \"s\"").expect("lex");
        assert_eq!(t.text, "var x = 1 + \"s\"");
        let kinds: Vec<TokenKind> = t.tokens.iter().map(|t| t.kind).collect();
        assert!(kinds.contains(&TokenKind::Number));
        assert!(kinds.contains(&TokenKind::String));
        assert_eq!(kinds.iter().filter(|k| **k == TokenKind::Ident).count(), 1);
    }
}
