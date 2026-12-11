//! CJWasm：仓颉语言到 WebAssembly 编译器库。

pub mod ast;
pub mod chir;
pub mod cjpm;
pub mod codegen;
pub mod lexer;
pub mod macro_runtime;
pub mod memory;
pub mod metadata;
pub mod monomorph;
pub mod optimizer;
pub mod parser;
pub mod pipeline;
pub mod regex_prelude;
pub mod sema;
pub mod typeck;

/// 运行时检查模式开关（`--checked` / `--unchecked` CLI 选项）。
///
/// w59a：默认**开启**（对齐 cjc 语义——整数溢出/数组越界/移位/除零均为运行期
/// 可捕获异常或终止，而非静默 wrap）。开启后代码生成插入整数溢出检查、
/// 数组下标越界检查、`Assert.equals` 断言检查，并在 `_start` 中把 `main`
/// 的返回值作为进程退出码（仓颉运行期语义）。
/// CLI 通过环境变量控制：`--checked` 置 `CJWASM_CHECKED=1`（显式开启），
/// `--unchecked` 置 `CJWASM_UNCHECKED=1`（关闭，用于依赖 wrap 语义的场景）。
pub fn checked_mode() -> bool {
    if std::env::var("CJWASM_UNCHECKED").is_ok() {
        return false;
    }
    true
}