use crate::ast::{BinOp, Expr};
use crate::lexer::Token;
use crate::parser::{ParseError, ParseErrorAt, Parser};

/// 单条宏实参：可选的命名（`delta: value` 中的 `delta`）与值表达式。
struct MacroArgInfo {
    name: Option<String>,
    value: Expr,
}

impl Parser {
    /// 解析宏调用: @MacroName 或 @MacroName(args)
    ///
    /// 语法:
    /// - @MacroName
    /// - @MacroName(arg1, arg2, ...)
    ///
    /// 示例:
    /// - @Assert(a, b)
    /// - @Expect(result, 42)
    /// - @Deprecated
    /// - @sourceFile
    /// 解析宏调用的参数列表（当前 token 必须是 `(`），消费到匹配的 `)`。
    ///
    /// 容忍 unittest 宏 DSL 中的几种实参形态（不做语义处理）：
    /// - `@Assert[validator](cond)`
    /// - `@Assert(a, b, delta: 0.1)` — 命名/键值实参
    /// - `@Called(obj.field = _)` — 赋值型实参
    ///
    /// `macro_name` 用于对 unittest 断言宏（@Assert/@Expect/@PowerAssert）做
    /// 实参文法校验（w63c），其余宏不受影响。`skip_assertion_check` 为 true 时
    /// 跳过校验（带 `[...]` 属性列表的是自定义断言 `@Assert[foo]()`，实参形态
    /// 不受内置断言文法约束）。
    pub(crate) fn parse_macro_args(
        &mut self,
        macro_name: &str,
        skip_assertion_check: bool,
    ) -> Result<Vec<Expr>, ParseErrorAt> {
        let validate = !skip_assertion_check && is_unittest_assertion_macro(macro_name);
        // 用户宏 / unittest 属性宏的实参是**宏 token 流**（14.2.2）：可以是任意
        // token 序列（`@stub(.)`、`@stub(\)`、`@stub(continue)`、`@stub(we have
        // two \((and one))`），按 token 整体平衡跳过，不按表达式解析——否则
        // `continue`/`break` 等关键字会被语义层当作语句产生虚假错误。仅保留
        // 需要语义读参的 std.unittest 断言 / mock DSL 宏的表达式解析。
        if !macro_args_need_expr(macro_name) {
            // 14.2.2(19)：宏展开生成的代码中不能包含宏调用。`\@Name(...)` 在实参
            // 中被转义为字面量 `@` token；若其名字就是当前宏本身（该宏体若返回
            // 输入，则展开产物会出现同名宏调用），按 cjc 拒收。第一期未做真实
            // 展开，以此同名额判定保守保留该负面语义（如 a19_02）。
            self.reject_self_escaped_macro_in_args(macro_name)?;
            self.skip_balanced_mixed()?;
            return Ok(Vec::new());
        }
        let save_pos = self.pos;
        let save_pushback = self.pushback.clone();
        let (lparen_start, lparen_end) = self.at();
        self.expect(Token::LParen)?;
        // unittest mock DSL 中 `_` 可作为实参通配符（如 @On(a.intOpt(_))），
        // 仅在解析宏实参期间允许。
        let prev_wildcard = self.allow_wildcard_expr;
        self.allow_wildcard_expr = true;
        let result = self.parse_macro_args_inner();
        self.allow_wildcard_expr = prev_wildcard;
        let (args, trailing_comma) = match result {
            Ok(v) => v,
            Err(e) => {
                // 断言宏实参内部的语法错误同样附上源码行与插入符，便于
                // `// ASSERT: regex @Assert(...)\n | ^` 对齐 cjc。
                if validate {
                    return Err(self.macro_arg_diag_with_snippet(
                        format!("{}", e.error),
                        e.byte_start,
                        e.byte_end,
                    ));
                }
                // 非 unittest 断言宏：按宏 token 实参容忍——从 `(` 起整组
                // 平衡跳过（`\X` 视为字面量 token），实参不参与语义。
                if !is_unittest_assertion_macro(macro_name) {
                    self.pos = save_pos;
                    self.pushback = save_pushback;
                    self.skip_balanced_mixed()?;
                    return Ok(Vec::new());
                }
                return Err(e);
            }
        };
        if validate {
            self.check_unittest_assertion_macro_args(
                macro_name,
                &args,
                trailing_comma,
                lparen_start,
                lparen_end,
            )?;
        }
        Ok(args.into_iter().map(|a| a.value).collect())
    }

    fn parse_macro_args_inner(&mut self) -> Result<(Vec<MacroArgInfo>, bool), ParseErrorAt> {
        let mut args = Vec::new();
        let mut trailing_comma = false;
        if !self.check(&Token::RParen) {
            loop {
                // 命名实参 `name: value`（如 delta: 0.1）——只保留 value，
                // 名称记录在 MacroArgInfo 中供断言宏文法校验。
                let mut name = None;
                if matches!(self.peek(), Some(Token::Ident(_)))
                    && matches!(self.peek_at(1), Some(Token::Colon))
                {
                    if let Some(Token::Ident(n)) = self.advance() {
                        name = Some(n);
                    }
                    self.advance(); // :
                }
                let value = self.parse_macro_arg_value()?;
                args.push(MacroArgInfo { name, value });
                if !self.check(&Token::Comma) {
                    break;
                }
                self.advance(); // ,
                // 允许尾随逗号 @Assert(a, b,)（断言宏稍后按文法拒绝）
                if self.check(&Token::RParen) {
                    trailing_comma = true;
                    break;
                }
            }
        }
        self.expect(Token::RParen)?;
        Ok((args, trailing_comma))
    }

    /// unittest 断言宏（@Assert/@Expect/@PowerAssert）实参文法校验。
    ///
    /// 合法文法（与 cjc 1.0.5 std.unittest 实测一致）：
    /// - `@X(b)`                                  —— 单个布尔表达式
    /// - `@X(a, b)`                               —— 相等断言
    /// - `@X(a 'compare_operator' b)`             —— 显式比较
    /// - `@X(a 'compare_operator' b, delta: d)`   —— 近似比较
    /// - `@X(a, b, delta: d)`                     —— 近似相等
    ///
    /// 因此：位置实参只能有 1 个或 2 个且必须位于命名实参之前；命名实参只能
    /// 是 `delta` 且至多一个；不允许尾随逗号。仅 1 个位置实参 + `delta` 时，
    /// 该实参必须是顶层比较表达式（`<`/`>`/`<=`/`>=`/`==`/`!=`）。
    fn check_unittest_assertion_macro_args(
        &self,
        macro_name: &str,
        args: &[MacroArgInfo],
        trailing_comma: bool,
        span_start: usize,
        span_end: usize,
    ) -> Result<(), ParseErrorAt> {
        if !is_unittest_assertion_macro(macro_name) {
            return Ok(());
        }

        let pos_count = args.iter().filter(|a| a.name.is_none()).count();
        let named_count = args.len() - pos_count;
        let has_delta = args.iter().any(|a| a.name.as_deref() == Some("delta"));
        let unknown_named = args
            .iter()
            .any(|a| matches!(&a.name, Some(n) if n != "delta"));
        let mut seen_named = false;
        let mut positional_after_named = false;
        for a in args {
            if a.name.is_some() {
                seen_named = true;
            } else if seen_named {
                positional_after_named = true;
            }
        }

        let generic_invalid = trailing_comma
            || unknown_named
            || named_count > 1
            || positional_after_named
            || pos_count == 0
            || pos_count > 2;
        if generic_invalid {
            let message = format!(
                "Invalid syntax for @{n}: use @{n}(a, b), @{n}(b), @{n}(a 'compare_operator' b), \
                 @{n}(a 'compare_operator' b, delta: d) or @{n}(a, b, delta: d){period}",
                n = macro_name,
                period = if macro_name == "PowerAssert" { "." } else { "" },
            );
            return Err(self.macro_arg_diag_with_snippet(
                message,
                span_start,
                span_end,
            ));
        }

        if has_delta && pos_count == 1 {
            let sole_pos_is_cmp = args
                .iter()
                .find(|a| a.name.is_none())
                .map(|a| is_comparison_expr(&a.value))
                .unwrap_or(false);
            if !sole_pos_is_cmp {
                let message = format!(
                    "Invalid syntax for delta @{n}: use @{n}(x 'compare token' y, delta: delta).",
                    n = macro_name,
                );
                return Err(self.macro_arg_diag_with_snippet(
                    message,
                    span_start,
                    span_end,
                ));
            }
        }

        Ok(())
    }

    /// 构造宏实参诊断：错误文案 + 出错行原文 + 插入符行
    /// （对齐 cjc 的 `... | ^` 形制，便于 `// ASSERT: regex` 匹配）。
    fn macro_arg_diag_with_snippet(
        &self,
        message: String,
        span_start: usize,
        span_end: usize,
    ) -> ParseErrorAt {
        let mut text = message;
        if !self.source.is_empty() {
            let src = &self.source;
            let mut pos = span_start.min(src.len());
            while pos > 0 && !src.is_char_boundary(pos) {
                pos -= 1;
            }
            let line_start = src[..pos].rfind('\n').map(|i| i + 1).unwrap_or(0);
            let line_end = src[pos..]
                .find('\n')
                .map(|i| pos + i)
                .unwrap_or(src.len());
            let line = &src[line_start..line_end];
            let col = src[line_start..pos].chars().count();
            text.push('\n');
            text.push_str(line);
            text.push('\n');
            text.push_str(&" ".repeat(col.max(1)));
            text.push_str("| ^");
        }
        ParseErrorAt {
            error: ParseError::Message(text),
            byte_start: span_start,
            byte_end: span_end,
        }
    }

    /// 解析单个宏实参，容忍 `_` 通配符和 `lhs = rhs` 赋值型实参。
    fn parse_macro_arg_value(&mut self) -> Result<Expr, ParseErrorAt> {
        if self.check(&Token::Underscore) {
            self.advance();
            return Ok(Expr::Var("_".to_string()));
        }
        let lhs = self.parse_expr()?;
        if self.check(&Token::Assign) {
            self.advance();
            if self.check(&Token::Underscore) {
                self.advance();
                return Ok(Expr::Var("_".to_string()));
            }
            return self.parse_expr();
        }
        Ok(lhs)
    }

    /// w63b：`@AssertThrows` / `@ExpectThrows` 的实参列表。首个实参（body）
    /// 必须是表达式或块，否则给出与 cjc 一致的宏语义诊断：
    /// - `@AssertThrows({)` → `@AssertThrows: Invalid body, expected expression or block.`
    /// - body 表达式后还有多余 token → `... Body is not valid expression, there are
    ///   extra tokens after `<expr>`.`
    pub(crate) fn parse_throws_macro_args(
        &mut self,
        macro_name: &str,
    ) -> Result<Vec<Expr>, ParseErrorAt> {
        self.expect(Token::LParen)?;
        let mut args = Vec::new();
        if self.check(&Token::RParen) {
            self.advance();
            return Ok(args);
        }
        args.push(self.parse_throws_body(macro_name)?);
        while self.check(&Token::Comma) {
            self.advance();
            // 允许尾随逗号
            if self.check(&Token::RParen) {
                break;
            }
            args.push(self.parse_macro_arg_value()?);
        }
        self.expect(Token::RParen)?;
        Ok(args)
    }

    /// 解析 `@AssertThrows` / `@ExpectThrows` 的单个 body 实参。
    fn parse_throws_body(&mut self, macro_name: &str) -> Result<Expr, ParseErrorAt> {
        // `{)`：块在第一条语句之前就遇到 `)`，不是合法的表达式或块。
        if self.check(&Token::LBrace) && matches!(self.peek_at(1), Some(Token::RParen)) {
            return self.bail(ParseError::Message(format!(
                "@{}: Invalid body, expected expression or block.",
                macro_name
            )));
        }
        let start_pos = self.pos;
        let expr = match self.parse_expr() {
            Ok(e) => e,
            Err(err) => {
                // 块体内的“缺少语句分隔符”错误按 cjc 文本报告。
                if let ParseError::UnexpectedToken(tok, msg) = &err.error {
                    if msg.contains("语句之间缺少分隔符") {
                        let found = match tok {
                            Token::RParen => ")".to_string(),
                            other => format!("{:?}", other),
                        };
                        return Err(ParseErrorAt {
                            error: ParseError::Message(format!(
                                "error: expected ';' or '<NL>', found '{}'",
                                found
                            )),
                            byte_start: err.byte_start,
                            byte_end: err.byte_end,
                        });
                    }
                }
                return Err(err);
            }
        };
        // 赋值型 body（`@AssertThrows(a.field = 0)`）：与 parse_macro_arg_value 一致，
        // 接纳 `lhs = rhs` 形态（宏实参只保留右值，此处亦然）。
        if self.check(&Token::Assign) {
            self.advance();
            let value = if self.check(&Token::Underscore) {
                self.advance();
                Expr::Var("_".to_string())
            } else {
                self.parse_expr()?
            };
            if !self.check(&Token::Comma) && !self.check(&Token::RParen) {
                let text = self.macro_body_text(start_pos);
                return self.bail(ParseError::Message(format!(
                    "@{}: Body is not valid expression, there are extra tokens after `{}`.",
                    macro_name, text
                )));
            }
            return Ok(value);
        }
        // body 表达式后必须紧跟 `)` 或 `,`；否则说明多出了 token。
        if !self.check(&Token::Comma) && !self.check(&Token::RParen) {
            let text = self.macro_body_text(start_pos);
            return self.bail(ParseError::Message(format!(
                "@{}: Body is not valid expression, there are extra tokens after `{}`.",
                macro_name, text
            )));
        }
        Ok(expr)
    }

    /// 已消费 token 区间 `[start_pos, pos)` 对应的源码文本（用于诊断回显）。
    fn macro_body_text(&self, start_pos: usize) -> String {
        let end_pos = self.pos;
        if start_pos >= end_pos || end_pos > self.tokens.len() {
            return String::new();
        }
        let s = self.tokens[start_pos].0;
        let e = self.tokens[end_pos - 1].2;
        if s <= e && e <= self.source.len() {
            self.source[s..e].to_string()
        } else {
            String::new()
        }
    }

    pub(crate) fn parse_macro_call(&mut self) -> Result<Expr, ParseErrorAt> {
        // 1. 期望 @ 符号
        self.expect(Token::At)?;

        // 2. 解析宏名称
        let name = match self.advance() {
            Some(Token::Ident(s)) => s,
            Some(tok) => {
                return self.bail(ParseError::UnexpectedToken(
                    tok,
                    "macro name".to_string(),
                ));
            }
            None => return self.bail(ParseError::UnexpectedEof),
        };

        // 2b. 可选的宏属性/类型实参列表：@Assert[validator]、@AssertThrows[Exception]。
        //     整体平衡跳过，不做展开。带属性列表的是自定义断言（如
        //     `@Assert[nestedThrows]()`），其实参形态不做内置断言文法校验。
        let has_attr_list = self.check(&Token::LBracket);
        if has_attr_list {
            self.skip_balanced_mixed()?;
        }

        // 3. 解析参数列表 (可选)
        //    w63b：@AssertThrows / @ExpectThrows 的 body 实参须为表达式或块，
        //    解析失败时给出与 cjc 一致的宏语义诊断（见 parse_throws_macro_args）。
        let mut args = if self.check(&Token::LParen) {
            if name == "AssertThrows" || name == "ExpectThrows" {
                self.parse_throws_macro_args(&name)?
            } else {
                self.parse_macro_args(&name, has_attr_list)?
            }
        } else {
            Vec::new()
        };

        // 3b. 宏的尾随块参数：@EnsurePreparedToMock { => ... }
        //     （lambda 形式的块，作为宏实参接纳，不做展开）
        if self.check(&Token::LBrace) && self.brace_starts_lambda() {
            args.push(self.parse_primary()?);
        }

        // 3c. 无圆括号的嵌套宏输入：`@Outer @Inner(22+3)`——内部宏表达式是
        //     外部宏的输入（14.2.4(2)：内层先执行，结果作为外层实参 token）。
        //     仅在同一行内视为嵌套；跨行 `@A` 换行 `@B` 是两条独立语句。
        //     内层宏名须在作用域内可见（通配符 / 显式导入 / 同文件宏定义）；
        //     否则按旧的“两条语句”路径处理并交由语句分隔规则拒收
        //     （14.2.5(3)：宏调用须能看到宏定义）。
        if args.is_empty()
            && self.check(&Token::At)
            && !self.newline_before_current()
            && self.nested_input_macro_visible()
        {
            args.push(self.parse_macro_call()?);
        }

        Ok(Expr::Macro { name, args })
    }

    /// 嵌套宏输入 `@Outer @Inner(...)` 的内层宏名是否可见（紧邻 `@` 后的标识符）。
    fn nested_input_macro_visible(&self) -> bool {
        match self.tokens.get(self.pos + 1).map(|t| &t.1) {
            Some(Token::Ident(n)) => self.macro_name_visible(n),
            // 非标识符：交给正常解析报更具体的错误。
            _ => true,
        }
    }

    /// 扫描当前 `(` 起的宏 token 实参，若出现 `\@Name(...)` 且 `Name` 即外层
    /// 宏名，则按 14.2.2(19)（生成代码不能含宏调用）拒收。不作消费。
    fn reject_self_escaped_macro_in_args(&self, name: &str) -> Result<(), ParseErrorAt> {
        let mut i = self.pos;
        let mut depth = 0i32;
        while i < self.tokens.len() {
            match &self.tokens[i].1 {
                Token::LParen | Token::LBracket | Token::LBrace => depth += 1,
                Token::RParen | Token::RBracket | Token::RBrace => {
                    depth -= 1;
                    if depth <= 0 {
                        return Ok(());
                    }
                }
                Token::Backslash => {
                    if matches!(self.tokens.get(i + 1).map(|t| &t.1), Some(Token::At)) {
                        if let Some(Token::Ident(n)) = self.tokens.get(i + 2).map(|t| &t.1) {
                            if n == name {
                                let (s, e) = (self.tokens[i].0, self.tokens[i + 2].2);
                                return Err(ParseErrorAt {
                                    error: ParseError::Message(
                                        "宏展开生成的代码中不能包含宏调用（14.2.2(19)）"
                                            .to_string(),
                                    ),
                                    byte_start: s,
                                    byte_end: e,
                                });
                            }
                        }
                    }
                    // `\X` 视为单个字面量 token，跳过其后的 token。
                    i += 2;
                    continue;
                }
                _ => {}
            }
            i += 1;
        }
        Ok(())
    }
}

/// 是否为 unittest 断言宏（@Assert/@Expect/@PowerAssert）——需要实参文法校验。
fn is_unittest_assertion_macro(name: &str) -> bool {
    matches!(name, "Assert" | "Expect" | "PowerAssert")
}

/// 实参是否需要按表达式解析（保留语义读参的 std.unittest 断言 / mock DSL 宏）。
///
/// 其余宏（用户宏、属性宏）的实参是宏 token 流，按 token 平衡跳过即可；若按
/// 表达式解析会把 `continue`/`break`/`return` 等 token 误当语句送入语义层。
fn macro_args_need_expr(name: &str) -> bool {
    matches!(
        name,
        "Assert"
            | "Expect"
            | "PowerAssert"
            | "On"
            | "Called"
            | "FailExpect"
            | "Fail"
            | "UnittestOption"
            | "CustomAssertion"
    )
}

/// 是否为顶层比较表达式（`<` / `>` / `<=` / `>=` / `==` / `!=`）。
/// 供 @Assert/@Expect/@PowerAssert 的 `(比较表达式, delta: d)` 文法判定。
fn is_comparison_expr(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::Binary {
            op: BinOp::Eq
                | BinOp::NotEq
                | BinOp::Lt
                | BinOp::Gt
                | BinOp::LtEq
                | BinOp::GtEq,
            ..
        }
    )
}

// ============================================================================
// w100a：@Derive 展开（第一期：ToString / Equatable）
//
// 展开策略：在解析器内部、类型声明解析结束时合成「手写等价」的方法 AST 节点，
// 由既有 sema/CHIR 链路像用户代码一样处理（详见 .compat-run/macro-subsystem-design.md）。
// ============================================================================

/// 合成方法的第一形参类型（`Type::Struct(name, type_args)`）。
fn derive_self_ty(type_name: &str, type_args: &[crate::ast::Type]) -> crate::ast::Type {
    crate::ast::Type::Struct(type_name.to_string(), type_args.to_vec())
}

/// 合成方法的统一构造函数（首形参固定为 `this: <self_ty>`）。
fn derive_method(
    fq_name: String,
    self_ty: crate::ast::Type,
    extra_params: Vec<crate::ast::Param>,
    ret: Option<crate::ast::Type>,
    body: Vec<crate::ast::Stmt>,
) -> crate::ast::Function {
    let mut params = vec![crate::ast::Param {
        name: "this".to_string(),
        ty: self_ty,
        default: None,
        variadic: false,
        is_named: false,
        is_inout: false,
    }];
    params.extend(extra_params);
    crate::ast::Function {
        visibility: crate::ast::Visibility::Public,
        name: fq_name,
        type_params: vec![],
        constraints: vec![],
        params,
        return_type: ret,
        throws: None,
        body,
        extern_import: None,
        is_const: false,
        is_unsafe: false,
        is_c_func: false,
        is_mut: false,
    }
}

fn derive_has_method(
    fq_name: &str,
    methods: &[crate::ast::Function],
    pending: &[crate::ast::Function],
) -> bool {
    methods.iter().chain(pending.iter()).any(|f| f.name == fq_name)
}

/// 参与派生的实例字段（剔除 `@DeriveExclude` 与 static；按 `@DeriveOrder` 重排）。
fn derive_ordered_fields<'a>(
    fields: &'a [crate::ast::FieldDef],
    excluded: &std::collections::HashSet<String>,
    order: Option<&[String]>,
) -> Vec<&'a crate::ast::FieldDef> {
    let mut chosen: Vec<&crate::ast::FieldDef> = fields
        .iter()
        .filter(|f| !f.is_static && !excluded.contains(&f.name))
        .collect();
    if let Some(order) = order {
        let mut out: Vec<&crate::ast::FieldDef> = Vec::with_capacity(chosen.len());
        for name in order {
            if let Some(pos) = chosen.iter().position(|f| &f.name == name) {
                out.push(chosen.remove(pos));
            }
        }
        out.extend(chosen);
        chosen = out;
    }
    chosen
}

/// w102b：参与派生的成员名（实例字段剔除 `@DeriveExclude`/static 后，并入
/// `@DeriveInclude` 属性），按 `@DeriveOrder` 的**成员位**重排。
///
/// 与 [`derive_ordered_fields`] 的差别：`@DeriveInclude` 属性与字段统一参与排序，
/// 使被 `@DeriveOrder` 显式指名的 include 属性落在其声明位（修复其恒追加尾部）。
fn derive_ordered_member_names(
    fields: &[crate::ast::FieldDef],
    excluded: &std::collections::HashSet<String>,
    included_props: &[String],
    order: Option<&[String]>,
) -> Vec<String> {
    let mut chosen: Vec<String> = fields
        .iter()
        .filter(|f| !f.is_static && !excluded.contains(&f.name))
        .map(|f| f.name.clone())
        .collect();
    chosen.extend(included_props.iter().cloned());
    if let Some(order) = order {
        let mut out: Vec<String> = Vec::with_capacity(chosen.len());
        for name in order {
            if let Some(pos) = chosen.iter().position(|n| n == name) {
                out.push(chosen.remove(pos));
            }
        }
        out.extend(chosen);
        chosen = out;
    }
    chosen
}

/// w102b：`@DeriveOrder[...]` 校验（成员解析后、派生展开前调用）。
///
/// cjc 1.0.5 实测：重复成员 / 不存在的成员 / 未覆盖全部参与成员 均报错。
/// 返回 `Err(诊断)` 表示应拒绝；`Ok(())` 表示顺序合法（用于后续重排）。
pub(crate) fn validate_derive_order(
    order: &[String],
    fields: &[crate::ast::FieldDef],
    excluded: &std::collections::HashSet<String>,
    included_props: &[String],
) -> Result<(), String> {
    use std::collections::HashSet;
    // 参与派生的成员集合（声明序）：实例字段（剔除 exclude/static）+ include 属性。
    let mut participating: Vec<String> = fields
        .iter()
        .filter(|f| !f.is_static && !excluded.contains(&f.name))
        .map(|f| f.name.clone())
        .collect();
    participating.extend(included_props.iter().cloned());
    let pset: HashSet<&String> = participating.iter().collect();
    // 1) 重复成员。
    let mut seen: HashSet<&String> = HashSet::new();
    for name in order {
        if !seen.insert(name) {
            return Err(format!("'{}' is duplicated in @DeriveOrder", name));
        }
    }
    // 2) 不存在的成员。
    for name in order {
        if !pset.contains(name) {
            return Err(format!("'{}' is not a member of struct", name));
        }
    }
    // 3) 未覆盖全部参与成员（cjc: `Not all attributes included: [..]`）。
    let oset: HashSet<&String> = order.iter().collect();
    let missing: Vec<&String> = participating
        .iter()
        .filter(|n| !oset.contains(n))
        .collect();
    if !missing.is_empty() {
        let names: Vec<String> = missing.iter().map(|s| s.to_string()).collect();
        return Err(format!("Not all attributes included: {:?}", names));
    }
    Ok(())
}

/// 字段/表达式的插值部分：`name: value`。
fn derive_named_value_parts(name: &str, value: crate::ast::Expr) -> Vec<crate::ast::InterpolatePart> {
    vec![
        crate::ast::InterpolatePart::Literal(format!("{}: ", name)),
        crate::ast::InterpolatePart::Expr(Box::new(value)),
    ]
}

fn derive_this_field(name: &str) -> crate::ast::Expr {
    crate::ast::Expr::Field {
        object: Box::new(crate::ast::Expr::Var("this".to_string())),
        field: name.to_string(),
    }
}

/// 合成方法第二形参 `o` 的字段访问（`o.name`，用于逐字段比较/相等）。
fn derive_other_field(name: &str) -> crate::ast::Expr {
    crate::ast::Expr::Field {
        object: Box::new(crate::ast::Expr::Var("o".to_string())),
        field: name.to_string(),
    }
}

/// 合成方法的第二形参（`o: <self_ty>`，与 `this` 同型）。
fn derive_other_param(type_name: &str, type_args: &[crate::ast::Type]) -> crate::ast::Param {
    crate::ast::Param {
        name: "o".to_string(),
        ty: derive_self_ty(type_name, type_args),
        default: None,
        variadic: false,
        is_named: false,
        is_inout: false,
    }
}

/// 内建 `Ordering` 枚举常量（`Ordering.LT` / `EQ` / `GT`）。
fn derive_ordering_const(variant: &str) -> crate::ast::Expr {
    crate::ast::Expr::VariantConst {
        enum_name: "Ordering".to_string(),
        variant_name: variant.to_string(),
        arg: None,
        type_args: None,
    }
}

/// 内建 `Ordering` 返回类型。
fn derive_ordering_ty() -> crate::ast::Type {
    crate::ast::Type::Struct("Ordering".to_string(), Vec::new())
}

/// 把表达式包成块（`{ expr }`），用于 `if` 分支等需要块的位置。
fn derive_block(expr: crate::ast::Expr) -> crate::ast::Expr {
    crate::ast::Expr::Block(Vec::new(), Some(Box::new(expr)))
}

/// 生成逐成员字典序比较表达式（返回 `Ordering`）：
/// 依次比较 `(l0 vs r0)`、`(l1 vs r1)`…，首个不等项决定 LT/GT，全部相等返回 EQ。
fn derive_lex_compare(pairs: Vec<(crate::ast::Expr, crate::ast::Expr)>) -> crate::ast::Expr {
    let mut acc = derive_ordering_const("EQ");
    for (l, r) in pairs.into_iter().rev() {
        let gt = crate::ast::Expr::If {
            cond: Box::new(crate::ast::Expr::Binary {
                op: crate::ast::BinOp::Gt,
                left: Box::new(l.clone()),
                right: Box::new(r.clone()),
            }),
            then_branch: Box::new(derive_block(derive_ordering_const("GT"))),
            else_branch: Some(Box::new(derive_block(acc))),
        };
        acc = crate::ast::Expr::If {
            cond: Box::new(crate::ast::Expr::Binary {
                op: crate::ast::BinOp::Lt,
                left: Box::new(l),
                right: Box::new(r),
            }),
            then_branch: Box::new(derive_block(derive_ordering_const("LT"))),
            else_branch: Some(Box::new(derive_block(gt))),
        };
    }
    acc
}

/// 派生 hashCode 的混入种子（非零，避免首成员未混入；仅需稳定且能充分混合，
/// 不参与可观察语义）。
const DERIVE_HASH_SEED: i64 = 0x2545_F491_4F6C_DD1D;

/// 派生 hashCode 内部累加变量名。
const DERIVE_HASH_ACC: &str = "__hash_acc";

/// `value.hashCode()`：把成员值经各自 `hashCode` 归一为 Int64 后参与混入。
/// 整型 hashCode 即自身、String 走内容 wyhash、嵌套派生类型走其派生 hashCode，
/// 与 cjc `DefaultHasher.write(成员)` 的口径一致（逐成员值参与、同值同 hash）。
fn derive_hash_code_of(value: crate::ast::Expr) -> crate::ast::Expr {
    crate::ast::Expr::MethodCall {
        object: Box::new(value),
        method: "hashCode".to_string(),
        args: vec![],
        named_args: vec![],
        type_args: None,
        optional: false,
    }
}

/// 把 `value` 的 hash 混入当前累加值 `h`：`rot13(h) ^ value.hashCode()`，
/// 其中 `rot13(h) = (h << 13) | ((h >> 51) & 0x1FFF)`。
///
/// w104d：改为逐成员 mix（此前派生体经 `DefaultHasher().write(..).finish()`，而
/// DefaultHasher 无运行期实现 → hashCode 恒为同一常量，同型不同值同 hash）。
/// 仅用移位/按位与/或/异或（不触发 checked 模式下的加/乘溢出陷阱），逐成员累积，
/// 保证不同成员值产生不同 hash、相同输入确定性一致。
///
/// 注意 `h >> 51` 在 Int64 上是算术右移（高位补符号位），必须先 `& 0x1FFF`
/// 只保留真实移入的 13 位，否则符号位会用「置 1」掩盖掉 `h << 13` 带来的低位
/// 差异（实测会让不同成员值塌缩为同一 hash）。
fn derive_hash_mix(h: crate::ast::Expr, value: crate::ast::Expr) -> crate::ast::Expr {
    use crate::ast::{BinOp, Expr};
    let right = Expr::Binary {
        op: BinOp::BitAnd,
        left: Box::new(Expr::Binary {
            op: BinOp::Shr,
            left: Box::new(h.clone()),
            right: Box::new(Expr::Integer(51)),
        }),
        right: Box::new(Expr::Integer(0x1FFF)),
    };
    let rot = Expr::Binary {
        op: BinOp::BitOr,
        left: Box::new(Expr::Binary {
            op: BinOp::Shl,
            left: Box::new(h),
            right: Box::new(Expr::Integer(13)),
        }),
        right: Box::new(right),
    };
    Expr::Binary {
        op: BinOp::BitXor,
        left: Box::new(rot),
        right: Box::new(derive_hash_code_of(value)),
    }
}

/// `var __hash_acc: Int64 = <seed>`（滚动累加初值）。
fn derive_hash_acc_var() -> crate::ast::Stmt {
    crate::ast::Stmt::Var {
        pattern: crate::ast::Pattern::Binding(DERIVE_HASH_ACC.to_string()),
        ty: Some(crate::ast::Type::Int64),
        value: crate::ast::Expr::Integer(DERIVE_HASH_SEED),
    }
}

/// `__hash_acc = rot13(__hash_acc) ^ value.hashCode()`（把 value 混入累加值）。
fn derive_hash_accumulate(value: crate::ast::Expr) -> crate::ast::Stmt {
    crate::ast::Stmt::Assign {
        target: crate::ast::AssignTarget::Var(DERIVE_HASH_ACC.to_string()),
        value: derive_hash_mix(
            crate::ast::Expr::Var(DERIVE_HASH_ACC.to_string()),
            value,
        ),
    }
}

/// w104c 合并：已归一为 Int64 的 hash 值直接混入（不再二次 `.hashCode()`），
/// 用于泛型载荷的「插值取串 hash」路径。
fn derive_hash_accumulate_raw(hv: crate::ast::Expr) -> crate::ast::Stmt {
    use crate::ast::{BinOp, Expr};
    let h = Expr::Var(DERIVE_HASH_ACC.to_string());
    let right = Expr::Binary {
        op: BinOp::BitAnd,
        left: Box::new(Expr::Binary {
            op: BinOp::Shr,
            left: Box::new(h.clone()),
            right: Box::new(Expr::Integer(51)),
        }),
        right: Box::new(Expr::Integer(0x1FFF)),
    };
    let rot = Expr::Binary {
        op: BinOp::BitOr,
        left: Box::new(Expr::Binary {
            op: BinOp::Shl,
            left: Box::new(h),
            right: Box::new(Expr::Integer(13)),
        }),
        right: Box::new(right),
    };
    crate::ast::Stmt::Assign {
        target: crate::ast::AssignTarget::Var(DERIVE_HASH_ACC.to_string()),
        value: Expr::Binary {
            op: BinOp::BitXor,
            left: Box::new(rot),
            right: Box::new(hv),
        },
    }
}

fn derive_enum_payload_ty(
    payload: &Option<crate::ast::Type>,
    idx: usize,
) -> Option<&crate::ast::Type> {
    match payload {
        Some(crate::ast::Type::Tuple(ts)) => ts.get(idx),
        other => other.as_ref(),
    }
}

/// `return __hash_acc`。
fn derive_hash_return() -> crate::ast::Stmt {
    crate::ast::Stmt::Return(Some(crate::ast::Expr::Var(DERIVE_HASH_ACC.to_string())))
}

/// 生成 enum 变体的关联值模式。
///
/// `bind = Some(prefix)` 时把载荷逐项绑定为 `<prefix><i>`；否则用通配符占位

/// （用于「变体判别即足以决定序」的非同变体分支）。返回 (模式, 绑定变量名)。
fn derive_enum_payload_pattern(
    payload: &Option<crate::ast::Type>,
    bind: Option<&str>,
) -> (Option<crate::ast::Pattern>, Vec<String>) {
    use crate::ast::Pattern;
    match payload {
        None => (None, vec![]),
        Some(crate::ast::Type::Tuple(ts)) => {
            match bind {
                Some(prefix) => {
                    let vars: Vec<String> =
                        (0..ts.len()).map(|i| format!("{}{}", prefix, i)).collect();
                    let pat = Pattern::Tuple(
                        vars.iter().map(|n| Pattern::Binding(n.clone())).collect(),
                    );
                    (Some(pat), vars)
                }
                None => {
                    let pat = Pattern::Tuple(ts.iter().map(|_| Pattern::Wildcard).collect());
                    (Some(pat), vec![])
                }
            }
        }
        Some(_) => match bind {
            Some(prefix) => {
                let var = format!("{}0", prefix);
                (Some(Pattern::Binding(var.clone())), vec![var])
            }
            None => (Some(Pattern::Wildcard), vec![]),
        },
    }
}

/// 生成 struct/class 的 `T.compare(o): Ordering`（逐字段字典序）。
fn build_struct_compare(
    type_name: &str,
    type_args: &[crate::ast::Type],
    fields: &[crate::ast::FieldDef],
    excluded: &std::collections::HashSet<String>,
    included_props: &[String],
    order: Option<&[String]>,
) -> crate::ast::Function {
    let mut pairs: Vec<(crate::ast::Expr, crate::ast::Expr)> = Vec::new();
    for name in derive_ordered_member_names(fields, excluded, included_props, order) {
        pairs.push((derive_this_field(&name), derive_other_field(&name)));
    }
    let cmp = derive_lex_compare(pairs);
    derive_method(
        format!("{}.compare", type_name),
        derive_self_ty(type_name, type_args),
        vec![derive_other_param(type_name, type_args)],
        Some(derive_ordering_ty()),
        vec![crate::ast::Stmt::Return(Some(cmp))],
    )
}

/// 生成 `<` / `<=` / `>` / `>=` 运算符（委托 `this.compare(o)` 与 `Ordering` 判定）。
fn build_ordering_ops(
    type_name: &str,
    type_args: &[crate::ast::Type],
    methods: &[crate::ast::Function],
    pending: &[crate::ast::Function],
) -> Vec<crate::ast::Function> {
    let compare_call = || crate::ast::Expr::MethodCall {
        object: Box::new(crate::ast::Expr::Var("this".to_string())),
        method: "compare".to_string(),
        args: vec![crate::ast::Expr::Var("o".to_string())],
        named_args: vec![],
        type_args: None,
        optional: false,
    };
    // (方法名, 与 Ordering 常量的比较运算符, Ordering 常量)
    let specs = [
        ("op_lt", crate::ast::BinOp::Eq, "LT"),
        ("op_le", crate::ast::BinOp::NotEq, "GT"),
        ("op_gt", crate::ast::BinOp::Eq, "GT"),
        ("op_ge", crate::ast::BinOp::NotEq, "LT"),
    ];
    let mut out = Vec::new();
    for (op_name, binop, ord) in specs {
        let fq = format!("{}.{}", type_name, op_name);
        if derive_has_method(&fq, methods, pending) {
            continue;
        }
        let body = crate::ast::Expr::Binary {
            op: binop,
            left: Box::new(compare_call()),
            right: Box::new(derive_ordering_const(ord)),
        };
        out.push(derive_method(
            fq,
            derive_self_ty(type_name, type_args),
            vec![derive_other_param(type_name, type_args)],
            Some(crate::ast::Type::Bool),
            vec![crate::ast::Stmt::Return(Some(body))],
        ));
    }
    out
}

/// 生成 struct/class 的 `T.hashCode(): Int64`。
///
/// 口径与 std.deriving 一致：按参与派生的成员顺序，把每个成员值的 `hashCode`
/// 依次混入一个 `Int64` 累加变量后返回。w104d 起改为显式逐成员 mix（不再依赖
/// 无运行期实现的 `DefaultHasher`），使同型不同值产生不同 hash；
/// cjc 1.0.5 实测：同型不同值 → 不同 hash，同值 → 同 hash。
fn build_struct_hash_code(
    type_name: &str,
    type_args: &[crate::ast::Type],

    fields: &[crate::ast::FieldDef],
    excluded: &std::collections::HashSet<String>,
    included_props: &[String],
    order: Option<&[String]>,
) -> crate::ast::Function {
    let mut body = vec![derive_hash_acc_var()];
    for name in derive_ordered_member_names(fields, excluded, included_props, order) {
        body.push(derive_hash_accumulate(derive_this_field(&name)));
    }
    body.push(derive_hash_return());
    derive_method(
        format!("{}.hashCode", type_name),
        derive_self_ty(type_name, type_args),

        vec![],
        Some(crate::ast::Type::Int64),
        body,
    )
}

/// 生成 struct/class 的 `T.toString()`（`TypeName(f1: v1, f2: v2, ...)`）。
fn build_struct_to_string(
    type_name: &str,
    type_args: &[crate::ast::Type],
    fields: &[crate::ast::FieldDef],
    excluded: &std::collections::HashSet<String>,
    included_props: &[String],
    order: Option<&[String]>,
) -> crate::ast::Function {
    let mut parts: Vec<crate::ast::InterpolatePart> = vec![
        crate::ast::InterpolatePart::Literal(format!("{}(", type_name)),
    ];
    let mut first = true;
    for name in derive_ordered_member_names(fields, excluded, included_props, order) {
        if !first {
            parts.push(crate::ast::InterpolatePart::Literal(", ".to_string()));
        }
        first = false;
        parts.extend(derive_named_value_parts(&name, derive_this_field(&name)));
    }
    parts.push(crate::ast::InterpolatePart::Literal(")".to_string()));
    derive_method(
        format!("{}.toString", type_name),
        derive_self_ty(type_name, type_args),
        vec![],
        Some(crate::ast::Type::String),
        vec![crate::ast::Stmt::Return(Some(crate::ast::Expr::Interpolate(
            parts,
        )))],
    )
}

/// 生成 enum 的 `E.toString()`（`EnumName.Variant(p1, p2, ..., prop: v)`）。
fn build_enum_to_string(
    type_name: &str,
    type_args: &[crate::ast::Type],
    variants: &[crate::ast::EnumVariant],
    included_props: &[String],
) -> crate::ast::Function {
    let mut arms: Vec<crate::ast::MatchArm> = Vec::with_capacity(variants.len());
    for v in variants {
        // 载荷模式：Tuple(p...) / 单值 p0 / 无。
        let (payload_pat, payload_vars): (Option<crate::ast::Pattern>, Vec<String>) =
            match &v.payload {
                None => (None, vec![]),
                Some(crate::ast::Type::Tuple(ts)) => {
                    let vars: Vec<String> =
                        (0..ts.len()).map(|i| format!("__dp{}", i)).collect();
                    let pat = crate::ast::Pattern::Tuple(
                        vars.iter()
                            .map(|n| crate::ast::Pattern::Binding(n.clone()))
                            .collect(),
                    );
                    (Some(pat), vars)
                }
                Some(_) => {
                    let vars = vec!["__dp0".to_string()];
                    (Some(crate::ast::Pattern::Binding("__dp0".to_string())), vars)
                }
            };
        let mut parts: Vec<crate::ast::InterpolatePart> = vec![
            crate::ast::InterpolatePart::Literal(format!("{}.{}", type_name, v.name)),
        ];
        let has_payload = !payload_vars.is_empty();
        let need_parens = has_payload || !included_props.is_empty();
        if need_parens {
            parts.push(crate::ast::InterpolatePart::Literal("(".to_string()));
        }
        for (i, var) in payload_vars.iter().enumerate() {
            if i > 0 {
                parts.push(crate::ast::InterpolatePart::Literal(", ".to_string()));
            }
            parts.push(crate::ast::InterpolatePart::Expr(Box::new(
                crate::ast::Expr::Var(var.clone()),
            )));
        }
        for (i, p) in included_props.iter().enumerate() {
            if has_payload || i > 0 {
                parts.push(crate::ast::InterpolatePart::Literal(", ".to_string()));
            }
            parts.extend(derive_named_value_parts(p, derive_this_field(p)));
        }
        if need_parens {
            parts.push(crate::ast::InterpolatePart::Literal(")".to_string()));
        }
        arms.push(crate::ast::MatchArm {
            pattern: crate::ast::Pattern::Variant {
                enum_name: type_name.to_string(),
                variant_name: v.name.clone(),
                payload: payload_pat.map(Box::new),
            },
            guard: None,
            body: Box::new(crate::ast::Expr::Interpolate(parts)),
        });
    }
    derive_method(
        format!("{}.toString", type_name),
        derive_self_ty(type_name, type_args),
        vec![],
        Some(crate::ast::Type::String),
        vec![crate::ast::Stmt::Return(Some(crate::ast::Expr::Match {
            expr: Box::new(crate::ast::Expr::Var("this".to_string())),
            arms,
        }))],
    )
}

/// 生成 enum 的 `E.compare(o): Ordering`。
///
/// 字典序：先按变体声明顺序（判别式），同变体再逐载荷、再 `@DeriveInclude` 属性。
/// 展开为对 `this` 的 match，每个变体分支内再对 `o` 做全变体 match：
/// 变体序号小的为 LT、大的为 GT、相同则比较载荷/属性。
fn build_enum_compare(
    type_name: &str,
    type_args: &[crate::ast::Type],
    variants: &[crate::ast::EnumVariant],
    included_props: &[String],
) -> crate::ast::Function {
    let mut outer_arms: Vec<crate::ast::MatchArm> = Vec::with_capacity(variants.len());
    for (i, vi) in variants.iter().enumerate() {
        let (pat_i, vars_i) = derive_enum_payload_pattern(&vi.payload, Some("__dp"));
        let mut inner_arms: Vec<crate::ast::MatchArm> = Vec::with_capacity(variants.len());
        for (j, vj) in variants.iter().enumerate() {
            let (pat_j, vars_j) =
                derive_enum_payload_pattern(&vj.payload, if j == i { Some("__dq") } else { None });
            let body_expr = if j < i {
                derive_ordering_const("GT")
            } else if j > i {
                derive_ordering_const("LT")
            } else {
                let mut pairs: Vec<(crate::ast::Expr, crate::ast::Expr)> = Vec::new();
                for (a, b) in vars_i.iter().zip(vars_j.iter()) {
                    pairs.push((
                        crate::ast::Expr::Var(a.clone()),
                        crate::ast::Expr::Var(b.clone()),
                    ));
                }
                for p in included_props {
                    pairs.push((derive_this_field(p), derive_other_field(p)));
                }
                derive_lex_compare(pairs)
            };
            inner_arms.push(crate::ast::MatchArm {
                pattern: crate::ast::Pattern::Variant {
                    enum_name: type_name.to_string(),
                    variant_name: vj.name.clone(),
                    payload: pat_j.map(Box::new),
                },
                guard: None,
                body: Box::new(derive_block(body_expr)),
            });
        }
        outer_arms.push(crate::ast::MatchArm {
            pattern: crate::ast::Pattern::Variant {
                enum_name: type_name.to_string(),
                variant_name: vi.name.clone(),
                payload: pat_i.map(Box::new),
            },
            guard: None,
            body: Box::new(crate::ast::Expr::Match {
                expr: Box::new(crate::ast::Expr::Var("o".to_string())),
                arms: inner_arms,
            }),
        });
    }
    derive_method(
        format!("{}.compare", type_name),
        derive_self_ty(type_name, type_args),
        vec![derive_other_param(type_name, type_args)],
        Some(derive_ordering_ty()),
        vec![crate::ast::Stmt::Return(Some(crate::ast::Expr::Match {
            expr: Box::new(crate::ast::Expr::Var("this".to_string())),
            arms: outer_arms,
        }))],
    )
}

/// 生成 enum 的 `E.op_eq` / `E.op_ne`（结构相等：同变体且载荷逐项相等）。
///
/// `EnumDef.derives_equatable` 仅在 sema 层豁免「枚举默认不支持 ==」，运行期
/// `==` 走到 `E.op_eq`；对带载荷变体若只靠 tag/指针比较会误判（两个独立分配的
/// 载荷值指针不同）。此处合成结构相等，覆盖载荷与 `@DeriveInclude` 属性。
fn build_enum_equatable(
    type_name: &str,
    type_args: &[crate::ast::Type],
    variants: &[crate::ast::EnumVariant],
    included_props: &[String],
) -> Vec<crate::ast::Function> {
    let mut outer_arms: Vec<crate::ast::MatchArm> = Vec::with_capacity(variants.len());
    for (i, vi) in variants.iter().enumerate() {
        let (pat_i, vars_i) = derive_enum_payload_pattern(&vi.payload, Some("__ep"));
        let mut inner_arms: Vec<crate::ast::MatchArm> = Vec::with_capacity(variants.len());
        for (j, vj) in variants.iter().enumerate() {
            let (pat_j, vars_j) =
                derive_enum_payload_pattern(&vj.payload, if j == i { Some("__eq") } else { None });
            let body_expr = if j != i {
                crate::ast::Expr::Bool(false)
            } else {
                // 同变体：载荷逐项 == 且 include 属性 == 的合取；无成员则为 true。
                let mut acc: Option<crate::ast::Expr> = None;
                let mut conj = |eq: crate::ast::Expr| {
                    acc = Some(match acc.take() {
                        None => eq,
                        Some(prev) => crate::ast::Expr::Binary {
                            op: crate::ast::BinOp::LogicalAnd,
                            left: Box::new(prev),
                            right: Box::new(eq),
                        },
                    });
                };
                for (a, b) in vars_i.iter().zip(vars_j.iter()) {
                    conj(crate::ast::Expr::Binary {
                        op: crate::ast::BinOp::Eq,
                        left: Box::new(crate::ast::Expr::Var(a.clone())),
                        right: Box::new(crate::ast::Expr::Var(b.clone())),
                    });
                }
                for p in included_props {
                    conj(crate::ast::Expr::Binary {
                        op: crate::ast::BinOp::Eq,
                        left: Box::new(derive_this_field(p)),
                        right: Box::new(derive_other_field(p)),
                    });
                }
                acc.unwrap_or(crate::ast::Expr::Bool(true))
            };
            inner_arms.push(crate::ast::MatchArm {
                pattern: crate::ast::Pattern::Variant {
                    enum_name: type_name.to_string(),
                    variant_name: vj.name.clone(),
                    payload: pat_j.map(Box::new),
                },
                guard: None,
                body: Box::new(derive_block(body_expr)),
            });
        }
        outer_arms.push(crate::ast::MatchArm {
            pattern: crate::ast::Pattern::Variant {
                enum_name: type_name.to_string(),
                variant_name: vi.name.clone(),
                payload: pat_i.map(Box::new),
            },
            guard: None,
            body: Box::new(crate::ast::Expr::Match {
                expr: Box::new(crate::ast::Expr::Var("o".to_string())),
                arms: inner_arms,
            }),
        });
    }
    let eq_body = crate::ast::Stmt::Return(Some(crate::ast::Expr::Match {
        expr: Box::new(crate::ast::Expr::Var("this".to_string())),
        arms: outer_arms,
    }));
    let op_eq = derive_method(
        format!("{}.op_eq", type_name),
        derive_self_ty(type_name, type_args),
        vec![derive_other_param(type_name, type_args)],
        Some(crate::ast::Type::Bool),
        vec![eq_body],
    );
    // op_ne = !op_eq：直接对同一 match 取反会重复展开，改为调用本类型 op_eq。
    let op_ne = derive_method(
        format!("{}.op_ne", type_name),
        derive_self_ty(type_name, type_args),
        vec![derive_other_param(type_name, type_args)],
        Some(crate::ast::Type::Bool),
        vec![crate::ast::Stmt::Return(Some(crate::ast::Expr::Unary {
            op: crate::ast::UnaryOp::Not,
            expr: Box::new(crate::ast::Expr::MethodCall {
                object: Box::new(crate::ast::Expr::Var("this".to_string())),
                method: "op_eq".to_string(),
                args: vec![crate::ast::Expr::Var("o".to_string())],
                named_args: vec![],
                type_args: None,
                optional: false,
            }),
        }))],
    );
    vec![op_eq, op_ne]
}

/// 生成 enum 的 `E.hashCode(): Int64`。
///
/// 口径与 std.deriving 一致（cjc 1.0.5 实测）：变体判别式（0 起的声明序号）
/// 先参与混入，再按顺序混入各载荷与 `@DeriveInclude` 属性。w104d 起改为显式
/// 逐项 mix（不再依赖无运行期实现的 `DefaultHasher`），各分支把成员混入
/// 累加变量 `__hash_acc`，函数末尾统一返回该累加值。
fn build_enum_hash_code(
    type_name: &str,
    type_args: &[crate::ast::Type],

    variants: &[crate::ast::EnumVariant],
    included_props: &[String],
) -> crate::ast::Function {
    let mut arms: Vec<crate::ast::MatchArm> = Vec::with_capacity(variants.len());
    for (i, v) in variants.iter().enumerate() {
        let (pat, vars) = derive_enum_payload_pattern(&v.payload, Some("__hp"));
        let mut stmts: Vec<crate::ast::Stmt> =
            vec![derive_hash_accumulate(crate::ast::Expr::Integer(i as i64))];
        for (idx, var) in vars.iter().enumerate() {
            let e = crate::ast::Expr::Var(var.clone());
            let is_tp = matches!(
                derive_enum_payload_ty(&v.payload, idx),
                Some(crate::ast::Type::TypeParam(_))
            );
            if is_tp {
                // 泛型载荷经插值取串 hash（w104c 技巧并入：绕开泛型接收者方法
                // 派发缺口，String.hashCode 具体派发不依赖单态）。
                let hv = crate::ast::Expr::MethodCall {
                    object: Box::new(crate::ast::Expr::Interpolate(vec![
                        crate::ast::InterpolatePart::Expr(Box::new(e)),
                    ])),
                    method: "hashCode".to_string(),
                    args: vec![],
                    named_args: vec![],
                    type_args: None,
                    optional: false,
                };
                stmts.push(derive_hash_accumulate_raw(hv));
            } else {
                stmts.push(derive_hash_accumulate(e));
            }
        }
        for p in included_props {
            stmts.push(derive_hash_accumulate(derive_this_field(p)));
        }
        arms.push(crate::ast::MatchArm {
            pattern: crate::ast::Pattern::Variant {

                enum_name: type_name.to_string(),
                variant_name: v.name.clone(),
                payload: pat.map(Box::new),
            },
            guard: None,
            body: Box::new(crate::ast::Expr::Block(stmts, None)),
        });
    }
    derive_method(
        format!("{}.hashCode", type_name),
        derive_self_ty(type_name, type_args),
        vec![],
        Some(crate::ast::Type::Int64),
        vec![
            derive_hash_acc_var(),
            crate::ast::Stmt::Expr(crate::ast::Expr::Match {
                expr: Box::new(crate::ast::Expr::Var("this".to_string())),
                arms,
            }),
            derive_hash_return(),
        ],
    )
}


/// 生成 struct/class 的 `T.op_eq` / `T.op_ne`（逐字段 `==`）。
fn build_struct_equatable(
    type_name: &str,
    type_args: &[crate::ast::Type],
    fields: &[crate::ast::FieldDef],
    excluded: &std::collections::HashSet<String>,
) -> Vec<crate::ast::Function> {
    let chosen = derive_ordered_fields(fields, excluded, None);
    let mut acc: Option<crate::ast::Expr> = None;
    for f in chosen {
        let lhs = derive_this_field(&f.name);
        let rhs = crate::ast::Expr::Field {
            object: Box::new(crate::ast::Expr::Var("o".to_string())),
            field: f.name.clone(),
        };
        let eq = crate::ast::Expr::Binary {
            op: crate::ast::BinOp::Eq,
            left: Box::new(lhs),
            right: Box::new(rhs),
        };
        acc = Some(match acc {
            None => eq,
            Some(prev) => crate::ast::Expr::Binary {
                op: crate::ast::BinOp::LogicalAnd,
                left: Box::new(prev),
                right: Box::new(eq),
            },
        });
    }
    let conj = acc.unwrap_or(crate::ast::Expr::Bool(true));
    let other_param = || crate::ast::Param {
        name: "o".to_string(),
        ty: derive_self_ty(type_name, type_args),
        default: None,
        variadic: false,
        is_named: false,
        is_inout: false,
    };
    let op_eq = derive_method(
        format!("{}.op_eq", type_name),
        derive_self_ty(type_name, type_args),
        vec![other_param()],
        Some(crate::ast::Type::Bool),
        vec![crate::ast::Stmt::Return(Some(conj.clone()))],
    );
    let op_ne = derive_method(
        format!("{}.op_ne", type_name),
        derive_self_ty(type_name, type_args),
        vec![other_param()],
        Some(crate::ast::Type::Bool),
        vec![crate::ast::Stmt::Return(Some(crate::ast::Expr::Unary {
            op: crate::ast::UnaryOp::Not,
            expr: Box::new(conj),
        }))],
    );
    vec![op_eq, op_ne]
}

/// struct 派生展开入口。`derives` 为 `@Derive[...]` 的接口名列表。
///
/// w103b：泛型 struct 也展开派生。合成方法的 `this`/参数类型写成
/// `Struct(Name, [TypeParam(T)..])`（与手写泛型 struct 方法一致），方法体保留
/// 字段读取等无类型标注的表达式；随后由 monomorph 的泛型结构体方法特化
/// （`Name.method` → `Name$Args.method`）按实例化代入 `T`，cjc 亦为每个可见
/// 实例化生成派生实现。泛型模板方法本身不会被调用（调用点解析到特化名）。
pub(crate) fn expand_derives_for_struct(
    type_name: &str,
    type_params: &[String],
    fields: &[crate::ast::FieldDef],
    excluded: &std::collections::HashSet<String>,
    included_props: &[String],
    order: Option<&[String]>,
    methods: &[crate::ast::Function],
    pending: &[crate::ast::Function],
    derives: &[String],
) -> Vec<crate::ast::Function> {
    let mut out = Vec::new();
    let has = |n: &str| derives.iter().any(|d| d == n);
    let type_args: Vec<crate::ast::Type> = type_params
        .iter()
        .map(|t| crate::ast::Type::TypeParam(t.clone()))
        .collect();
    if has("ToString") && !derive_has_method(&format!("{}.toString", type_name), methods, pending) {
        out.push(build_struct_to_string(
            type_name,
            &type_args,
            fields,
            excluded,
            included_props,
            order,
        ));
    }
    if has("Equatable") || has("Comparable") {
        let fq = format!("{}.op_eq", type_name);
        if !derive_has_method(&fq, methods, pending) {
            out.extend(build_struct_equatable(
                type_name,
                &type_args,
                fields,
                excluded,
            ));
        }
    }
    if has("Comparable") {
        let fq = format!("{}.compare", type_name);
        if !derive_has_method(&fq, methods, pending) {
            out.push(build_struct_compare(
                type_name,
                &type_args,
                fields,
                excluded,
                included_props,
                order,
            ));
            out.extend(build_ordering_ops(type_name, &type_args, methods, pending));
        }
    }
    if has("Hashable") {
        let fq = format!("{}.hashCode", type_name);
        if !derive_has_method(&fq, methods, pending) {
            out.push(build_struct_hash_code(
                type_name,
                &type_args,
                fields,
                excluded,
                included_props,
                order,
            ));
        }
    }
    out
}

/// enum 派生展开入口（ToString；Equatable 走既有 `EnumDef.derives_equatable` 路径）。
pub(crate) fn expand_derives_for_enum(
    type_name: &str,
    type_params: &[String],
    variants: &[crate::ast::EnumVariant],
    included_props: &[String],
    methods: &[crate::ast::Function],
    pending: &[crate::ast::Function],
    derives: &[String],
) -> Vec<crate::ast::Function> {
    let mut out = Vec::new();
    let has = |n: &str| derives.iter().any(|d| d == n);
    // w104c：泛型 enum 也展开派生。合成方法的首形参类型写成
    // `Enum(Name, [TypeParam(T)..])`，随后由 monomorph 的泛型枚举方法特化
    // （`Name.method` → `Name$Args.method`）按实例化代入类型实参（与泛型
    // struct 派生同法；cjc 亦为每个可见实例化生成派生实现）。
    let type_args: Vec<crate::ast::Type> = type_params
        .iter()
        .map(|t| crate::ast::Type::TypeParam(t.clone()))
        .collect();
    if has("ToString") && !derive_has_method(&format!("{}.toString", type_name), methods, pending) {
        out.push(build_enum_to_string(
            type_name,
            &type_args,
            variants,
            included_props,
        ));
    }
    // @Derive[Equatable]/[Comparable]：合成结构相等 op_eq/op_ne（带载荷变体不能
    // 只靠 tag/指针比较；运行期 `==` 走 `E.op_eq`）。
    if has("Equatable") || has("Comparable") {
        let fq = format!("{}.op_eq", type_name);
        if !derive_has_method(&fq, methods, pending) {
            out.extend(build_enum_equatable(
                type_name,
                &type_args,
                variants,
                included_props,
            ));
        }
    }
    // @Derive[Comparable]：合成 compare + `<`/`<=`/`>`/`>=`。enum 的 `==`/`!=`
    // 由 `EnumDef.derives_equatable` 路径处理（decl.rs 对 Comparable 同步置位）。
    if has("Comparable") {
        let fq = format!("{}.compare", type_name);
        if !derive_has_method(&fq, methods, pending) {
            out.push(build_enum_compare(
                type_name,
                &type_args,
                variants,
                included_props,
            ));
            out.extend(build_ordering_ops(type_name, &type_args, methods, pending));
        }
    }
    if has("Hashable") {
        let fq = format!("{}.hashCode", type_name);
        if !derive_has_method(&fq, methods, pending) {
            out.push(build_enum_hash_code(
                type_name,
                &type_args,
                variants,
                included_props,
            ));
        }
    }
    out
}

// ===========================================================================
// 宏二期：quote()/$param 真实 token 展开
//
// cjc 宏执行期在本机不可链接，故这里实现**静态可判定的纯 quote 宏**展开：
//   macro M(p1: Tokens, p2: Tokens) { quote(<模板>) }      → 模板替换
//   macro M(p: Tokens) { quote($p) } / { <语句>; p }       → 实参透传
//   macro M(...) { Tokens() }                              → 展开为空
// 含 `$(...)` 插值、`Token(NL)` 拼接、条件/循环过程体的宏登记为“复杂宏”，
// 不做展开（保持第一期的语法容忍行为）。
//
// 展开在**去掉 quote 内容之前**的源码文本层面进行：先用原始源码收集宏定义
// （quote 模板原文仍然完整），再对已 strip 的源码做文本替换并重词法。模板
// 中的空白/换行原样保留，因此展开产物的语句分隔与真实源码一致。
// ===========================================================================

/// quote 模板中的一项：字面 token（含前导空白）或 `$参数` 插值。
#[derive(Clone, Debug)]
enum MacroTplItem {
    Lit { gap: String, text: String },
    Param { gap: String, index: usize },
}

/// 纯 quote 宏的展开体。
#[derive(Clone, Debug)]
enum MacroBody {
    /// `quote(...)` 模板。
    Template(Vec<MacroTplItem>),
    /// 宏体最终返回某个参数（`quote($p)` 已归为 Template；这里是 `{ ...; p }`）。
    PassThrough(usize),
    /// `Tokens()`：展开为空。
    Empty,
    /// w192a（阶段 A2）：宏体恰为一条顶层 `@Other(args)` 调用。展开该宏时先按参
    /// 数替换得到内层展开文本，再把该文本重新当作**本宏体**（当前宏的形参作用域）
    /// 求值——对应官方语义「内层宏展开结果并入外层宏体后再执行」
    ///（14.2.4(2)(16)、14.2.5(6)）。`args` 为各实参在宏体中的原文。
    NestedCall { name: String, args: Vec<String> },
    /// w194a（阶段 B2a）：文本展开无法静态规约的宏体（含 `Token(...)` 构造、
    /// Tokens 拼接、条件/return、宏体内 `@Other(...)` 调用等）。展开时把宏体
    /// 翻译成一段仓颉程序、由编译器自身编译为 wasm 交 `wasmtime` 执行，结果
    /// 词法校验后回灌。原文见 `MacroDef.raw_body`。
    Eval,
}

#[derive(Clone, Debug)]
struct MacroDef {
    /// w194a：宏名（用于执行路径生成被调宏函数与去重）。
    name: String,
    params: Vec<String>,
    body: MacroBody,
    /// w194a：宏体原文（花括号之间的源码），供 `MacroBody::Eval` 翻译执行。
    raw_body: String,
    /// 所属宏包名（用于 import 可见性判定）。
    package: String,
    /// 宏定义所在源文件编号（同文件定义可直接调用）。
    file_id: usize,
    /// w192a：宏定义所在文件 import 的包路径。宏体内 `@Other(...)` 的可见性应
    /// 按**定义点**的 import 上下文判定（官方：宏体在宏包内编译执行），而非调用
    /// 点文件（14.2.5(2)(6)）。
    imports: Vec<String>,
}

/// w196a：编译单元内普通包（非宏包）的顶层函数定义，供宏体编译期执行时
/// 调用所导入的普通函数（宏体被翻译成一段仓颉程序，该程序需能看到被调用函数的
/// 源码）。
#[derive(Clone, Debug)]
pub struct PlainFunc {
    pub package: String,
    pub name: String,
    /// 括号内的形参原文（`input: Int64`）。
    pub params: String,
    /// 返回类型原文（可空）。
    pub ret: String,
    /// 函数体原文（花括号之间）。
    pub body: String,
    pub is_public: bool,
}

/// 一次编译单元内的用户宏定义表（仅来自 `macro package` 文件）。
#[derive(Default, Clone, Debug)]
pub struct MacroDefs {
    by_name: std::collections::HashMap<String, Vec<MacroDef>>,
    /// 所有已声明的宏名（含 body 不可静态展开者），供宏名可见性校验（14.2.5）。
    decls: std::collections::HashMap<String, Vec<MacroDecl>>,
    /// 宏包 -> 其 `public import` 的其它包（用于宏名经再导出的可见性判定）。
    pub_reexports: std::collections::HashMap<String, Vec<String>>,
    /// w196a：宏体调用 `Assert.pass()`/`.pass()` 的宏名——此类调用在官方语义下
    /// 使编译**成功中止**（编译期宏执行到 pass 时结束，后续代码不再检查）。
    pub abort_macros: std::collections::HashSet<String>,
    /// w196a：编译单元内普通包的顶层函数，供宏体编译期执行时内联调用。
    pub plain_funcs: Vec<PlainFunc>,
    /// w198a：宏包文件中的顶层类定义原文 `(类名, 源码)`，供宏体编译期执行
    /// 的生成程序按需并入（如 `Visitor` 的访问者子类、语法树辅助类）。
    /// 只在生成程序确实引用该类名时并入，且跳过与前置部分同名的内建节点类。
    pub classes: Vec<(String, String)>,
}

#[derive(Clone, Debug)]
struct MacroDecl {
    package: String,
    file_id: usize,
}

impl MacroDefs {
    pub(crate) fn is_empty(&self) -> bool {
        self.by_name.is_empty() && self.decls.is_empty() && self.pub_reexports.is_empty()
    }

    fn get(&self, name: &str) -> Option<&Vec<MacroDef>> {
        self.by_name.get(name)
    }

    /// w196a：编译单元中是否出现了某「编译期成功中止」宏的调用（`@Name`）。
    /// 仅当调用点文本形式可见时判定；用于 main 在解析/校验前提前成功结束。
    pub fn invokes_abort_macro(&self, source: &str) -> bool {
        if self.abort_macros.is_empty() {
            return false;
        }
        let Ok(toks) = crate::lexer::Lexer::new(source).collect::<Result<Vec<_>, _>>() else {
            // 词法失败：退化为文本扫描（仅在确实存在 abort 宏时才会走到）。
            return self.abort_macros.iter().any(|n| {
                source
                    .find(&format!("@{}", n))
                    .map(|p| !source[..p].ends_with('\\'))
                    .unwrap_or(false)
            });
        };
        for w in toks.windows(2) {
            if matches!(w[0].1, crate::lexer::Token::At) {
                if let Some(name) = ident_text(source, &w[1]) {
                    if self.abort_macros.contains(name) {
                        return true;
                    }
                }
            }
        }
        false
    }
}

// ---------- 原始源码文本扫描（跳过注释/字符串） ----------

fn next_char(s: &str, i: usize) -> Option<(char, usize)> {
    s.get(i..).and_then(|r| r.chars().next()).map(|c| (c, i + c.len_utf8()))
}

fn is_ident_start(c: char) -> bool {
    c == '_' || c.is_alphabetic()
}

fn is_ident_cont(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

/// 跳过空白与注释（`//`、嵌套 `/* */`）。
fn skip_trivia(s: &str, mut i: usize) -> usize {
    while i < s.len() {
        let Some((c, n)) = next_char(s, i) else { break };
        if c.is_whitespace() {
            i = n;
            continue;
        }
        if s[i..].starts_with("//") {
            i = n + 1;
            while i < s.len() && s.as_bytes()[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if s[i..].starts_with("/*") {
            i = n + 1;
            let mut depth = 1i32;
            while i < s.len() && depth > 0 {
                if s[i..].starts_with("*/") {
                    depth -= 1;
                    i += 2;
                } else if s[i..].starts_with("/*") {
                    depth += 1;
                    i += 2;
                } else {
                    let Some((_, m)) = next_char(s, i) else { return s.len() };
                    i = m;
                }
            }
            continue;
        }
        break;
    }
    i
}

/// 读取一个标识符/关键字；返回 (词, 结束位置)。
fn read_word(s: &str, i: usize) -> Option<(String, usize)> {
    let (c, mut j) = next_char(s, i)?;
    if !is_ident_start(c) {
        return None;
    }
    while let Some((c2, n)) = next_char(s, j) {
        if !is_ident_cont(c2) {
            break;
        }
        j = n;
    }
    Some((s[i..j].to_string(), j))
}

/// 跳过字符串/字符字面量（`"..."` / `'...'`，处理反斜杠转义与三引号原始串）。
fn skip_literal(s: &str, i: usize) -> usize {
    let Some((q, mut j)) = next_char(s, i) else { return s.len() };
    // 三引号原始串
    let triple: String = std::iter::repeat(q).take(3).collect();
    if s[j..].starts_with(&triple) {
        let mut k = j + triple.len();
        while k < s.len() {
            if s[k..].starts_with(&triple) {
                return k + triple.len();
            }
            let Some((_, n)) = next_char(s, k) else { return s.len() };
            k = n;
        }
        return s.len();
    }
    while j < s.len() {
        let Some((c, n)) = next_char(s, j) else { return s.len() };
        if c == '\\' {
            let Some((_, n2)) = next_char(s, n) else { return s.len() };
            j = n2;
            continue;
        }
        if c == q {
            return n;
        }
        j = n;
    }
    s.len()
}

/// 从 `open_idx` 处的开括号找到匹配的闭括号（处理字符串/注释/`\` 转义）。
fn find_matching(s: &str, open_idx: usize, open: char, close: char) -> Option<usize> {
    let mut i = open_idx;
    let mut depth = 0i32;
    while i < s.len() {
        let (c, n) = next_char(s, i)?;
        match c {
            '"' | '\'' => {
                i = skip_literal(s, i);
                continue;
            }
            '\\' => {
                let (_, m) = next_char(s, n)?;
                i = m;
                continue;
            }
            '/' if s[n..].starts_with('/') => {
                i = n + 1;
                while i < s.len() && s.as_bytes()[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            '/' if s[n..].starts_with('*') => {
                i = n + 1;
                let mut d = 1i32;
                while i < s.len() && d > 0 {
                    if s[i..].starts_with("*/") {
                        d -= 1;
                        i += 2;
                    } else if s[i..].starts_with("/*") {
                        d += 1;
                        i += 2;
                    } else {
                        let (_, m) = next_char(s, i)?;
                        i = m;
                    }
                }
                continue;
            }
            c2 if c2 == open => depth += 1,
            c2 if c2 == close => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i = n;
    }
    None
}

/// 在源码中定位 `macro package <name>` 声明，返回包名。
fn macro_package_name(src: &str) -> Option<String> {
    let mut i = 0;
    while i < src.len() {
        i = skip_trivia(src, i);
        if i >= src.len() {
            break;
        }
        let (c, n) = next_char(src, i)?;
        if c == '"' || c == '\'' {
            i = skip_literal(src, i);
            continue;
        }
        if is_ident_start(c) {
            let (w, after) = read_word(src, i)?;
            if w == "macro" {
                let j = skip_trivia(src, after);
                if let Some((w2, after2)) = read_word(src, j) {
                    if w2 == "package" {
                        let k = skip_trivia(src, after2);
                        if let Some((pkg, _)) = read_word(src, k) {
                            return Some(pkg);
                        }
                    }
                }
            }
            i = after;
            continue;
        }
        i = n;
    }
    None
}

/// 切分参数列表文本 `name: Tokens, ...`，返回参数名。
fn parse_param_names(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    let mut pieces: Vec<&str> = Vec::new();
    for (idx, c) in text.char_indices() {
        match c {
            '<' | '(' | '[' | '{' => depth += 1,
            '>' | ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                pieces.push(&text[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    pieces.push(&text[start..]);
    for p in pieces {
        let p = p.trim();
        if p.is_empty() {
            continue;
        }
        let name = p.split(':').next().unwrap_or("").trim();
        if !name.is_empty() {
            out.push(name.to_string());
        }
    }
    out
}

fn is_ident_text(s: &str) -> bool {
    let mut ch = s.chars();
    match ch.next() {
        Some(c) if is_ident_start(c) => ch.all(is_ident_cont),
        _ => false,
    }
}

/// token 的源码文本若为标识符形态则返回（宏名可能与 `Nothing` 等关键字 token 重合）。
fn ident_text<'a>(src: &'a str, tok: &(usize, Token, usize)) -> Option<&'a str> {
    let t = src.get(tok.0..tok.2)?;
    if is_ident_text(t) {
        Some(t)
    } else {
        None
    }
}

/// 将 quote 内容解析为模板项（`$param` 插值；`$(...)` 视为复杂宏）。
fn parse_template(content: &str, params: &[String]) -> Option<Vec<MacroTplItem>> {
    let lexer = crate::lexer::Lexer::new(content);
    let toks: Vec<(usize, Token, usize)> = lexer.collect::<Result<Vec<_>, _>>().ok()?;
    let mut items = Vec::new();
    let mut i = 0usize;
    let mut cursor = 0usize;
    while i < toks.len() {
        let (s, tok, e) = &toks[i];
        match tok {
            Token::Dollar => {
                match toks.get(i + 1) {
                    Some(next_tok) => {
                        if let Some(txt) = ident_text(content, next_tok) {
                            let idx = params.iter().position(|p| p == txt)?;
                            items.push(MacroTplItem::Param {
                                gap: content[cursor..*s].to_string(),
                                index: idx,
                            });
                            cursor = next_tok.2;
                            i += 2;
                            continue;
                        }
                        // w191a：`$(param)` —— 括号插值的操作数恰为宏参数名时，
                        // 其值就是该实参 token 序列，可静态替换（`$(first)` 等价
                        // 于 `$first`）。仅接受「整个括号内就是一个参数标识符」的
                        // 形态；`$(x + 1)` / `$(F1(1))` / `$(t.toString())` 等需要
                        // 编译期求值的复杂插值仍按不可静态展开处理（返回 None），
                        // 交给后续宏体执行机制，不在文本展开器中猜测语义。
                        if matches!(next_tok.1, Token::LParen) {
                            let mut depth = 0i32;
                            let mut k = i + 1;
                            let mut close: Option<usize> = None;
                            while k < toks.len() {
                                match &toks[k].1 {
                                    Token::LParen => depth += 1,
                                    Token::RParen => {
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
                            let close = close?;
                            let lp_end = toks[i + 1].2;
                            let rp_start = toks[close].0;
                            let inner = content.get(lp_end..rp_start)?.trim();
                            if is_ident_text(inner) {
                                if let Some(idx) = params.iter().position(|p| p == inner) {
                                    items.push(MacroTplItem::Param {
                                        gap: content[cursor..*s].to_string(),
                                        index: idx,
                                    });
                                    cursor = toks[close].2;
                                    i = close + 1;
                                    continue;
                                }
                            }
                        }
                        // `$(...)` 代码插值：按复杂宏处理，不做展开。
                        return None;
                    }
                    None => return None,
                }
            }
            // 宏 token 转义 `\X`：展开为字面量 X（丢弃反斜杠）。w192a：此前只把
            // 游标推进到下一个 token 起点，后续 `\$x` 中的 `$` 仍会被当作插值
            // 起始（x 恰为宏参数时误替换、否则整段模板被拒）。这里直接把被转义
            // 的 token 作为普通字面项输出。
            Token::Backslash => {
                let (s2, _, e2) = toks.get(i + 1)?;
                items.push(MacroTplItem::Lit {
                    gap: content[cursor..*s].to_string(),
                    text: content[*s2..*e2].to_string(),
                });
                cursor = *e2;
                i += 2;
                continue;
            }
            _ => {
                items.push(MacroTplItem::Lit {
                    gap: content[cursor..*s].to_string(),
                    text: content[*s..*e].to_string(),
                });
                cursor = *e;
                i += 1;
            }
        }
    }
    Some(items)
}

/// 分析宏体，得到可静态展开的形态。
fn analyze_macro_body(body: &str, params: &[String]) -> Option<MacroBody> {
    // w192a：注释不是 quote 内容的一部分（14.1(7)：Lexer 不解析的注释/终止符被
    // 跳过）。先把注释原地替换为空格（保留换行与字节偏移），避免注释文本落入
    // 模板 gap 污染展开产物（`//` 行注释混入会把展开后的同行代码吞掉）。
    let stripped = strip_comments_to_spaces(body);
    let body: &str = &stripped;
    // w184a：宏体内调用 `Assert.pass()`/`.pass()` 表示「编译期直接判定通过」
    //（14.2.2 a21：@pass 宏吞掉后续 `1/0` 编译错误，compileonly 正例）。此类
    // 宏不做文本展开——展开会遗留后续非法代码使正例反被拒收（先前保留
    // Expr::Macro → 降级 Nop 的行为）。
    if body_contains_pass_abort(body) {
        return None;
    }
    // 统计顶层/任意位置的 `quote(` 调用。
    let mut quotes: Vec<usize> = Vec::new();
    let mut i = 0usize;
    while i < body.len() {
        i = skip_trivia(body, i);
        if i >= body.len() {
            break;
        }
        let (c, n) = next_char(body, i)?;
        if c == '"' || c == '\'' {
            i = skip_literal(body, i);
            continue;
        }
        if is_ident_start(c) {
            let (w, after) = read_word(body, i)?;
            if w == "quote" {
                let j = skip_trivia(body, after);
                if body[j..].starts_with('(') {
                    quotes.push(i);
                    // w192a：quote 内容中的 `quote` 只是模板里的普通 token，不是
                    // 又一个 quote 表达式——整组跳过，避免把 `quote(quote($x))`
                    //（内层先作为 token 返回、并入外层宏体后才求值）误判为「多
                    // quote 宏体」而拒绝展开（14.2.4(16)/14.2.5(6)）。
                    i = match find_matching(body, j, '(', ')') {
                        Some(pc) => pc + 1,
                        None => j,
                    };
                    continue;
                }
            }
            i = after;
            continue;
        }
        i = n;
    }

    // w192a（阶段 A1）：`var mc = quote(内容); ... quote($mc)` 绑定后使用。
    // 两个 quote 且首句为 Tokens 绑定、末条为 `quote($绑定名)` 时，展开结果
    // 即首句 quote 的内容（中间仅允许编译期 print/println 日志）。
    if quotes.len() == 2 {
        return analyze_quote_binding(body, params).map(MacroBody::Template);
    }

    if quotes.len() == 1 {
        let qpos = quotes[0];
        let after_word = qpos + "quote".len();
        let ppos = skip_trivia(body, after_word);
        if !body[ppos..].starts_with('(') {
            return None;
        }
        let pclose = find_matching(body, ppos, '(', ')')?;
        let before = body[..qpos].trim();
        let after = body[pclose + 1..].trim();
        // w184a：宏体允许在唯一 quote 之前有编译期日志语句
        //（`print("Compiling ...")` / `println(...)`）——宏执行时的日志对
        // 展开结果无副作用，可安全忽略。此前仅接受空/`return` 前缀，导致
        // 大量官方宏（PlusOne/Concat/GenerateClass/ToCpp 等）不可静态展开，
        // 表达式位调用退化为 0。
        // w195a：允许 quote 之前的「形参别名绑定」语句（`let r = token`）——
        // 宏常先给输入绑定局部名再在模板中经 `$形参` 使用（如
        // `macro quoteWrap(token: Tokens) { let r = token; quote(quote($token)) }`）。
        // 这些绑定不改变模板替换结果，可安全忽略。
        let before_ok = before.is_empty()
            || before == "return"
            || is_logging_prefix(before)
            || is_param_alias_bindings(before, params);
        let after_ok = after.is_empty() || after == ";";
        if before_ok && after_ok {
            let content = &body[ppos + 1..pclose];
            let items = parse_template(content, params)?;
            return Some(MacroBody::Template(items));
        }
        return None;
    }
    if !quotes.is_empty() {
        return None;
    }

    // 无 quote：`Tokens()` 为空展开；最终表达式为某参数则透传。
    let t = body.trim().trim_end_matches(';').trim();
    let t = t.strip_prefix("return").map(str::trim).unwrap_or(t);
    if t == "Tokens()" || t.is_empty() {
        return Some(MacroBody::Empty);
    }
    if let Some(idx) = params.iter().position(|p| p == t) {
        return Some(MacroBody::PassThrough(idx));
    }
    // w192a（阶段 A2）：宏体恰为一条顶层 `@Other(args)` 调用。
    if let Some((name, args)) = parse_top_level_macro_call(t) {
        return Some(MacroBody::NestedCall { name, args });
    }
    // `Assert.pass(); x` 之类：取最后一个分号后的表达式。
    find_last_param_expr(t, params).map(MacroBody::PassThrough)
}

/// w192a：把注释（`//` 行注释、嵌套 `/* */` 块注释）原地替换为空格，保留换行与
/// 全部字节偏移；字符串/字符字面量原样保留。用于剔除 quote 内容里的注释。
fn strip_comments_to_spaces(s: &str) -> String {
    let mut out: Vec<u8> = s.as_bytes().to_vec();
    let mut i = 0usize;
    while i < s.len() {
        let b = s.as_bytes()[i];
        if b == b'"' || b == b'\'' {
            // 字面量（含三引号/转义）整体跳过。
            i = skip_literal(s, i);
            continue;
        }
        if b == b'/' && i + 1 < s.len() && s.as_bytes()[i + 1] == b'/' {
            let mut j = i;
            while j < s.len() && s.as_bytes()[j] != b'\n' {
                out[j] = b' ';
                j += 1;
            }
            i = j;
            continue;
        }
        if b == b'/' && i + 1 < s.len() && s.as_bytes()[i + 1] == b'*' {
            let mut j = i;
            let mut depth = 0i32;
            while j < s.len() {
                if s.as_bytes()[j] == b'*' && j + 1 < s.len() && s.as_bytes()[j + 1] == b'/' {
                    out[j] = b' ';
                    out[j + 1] = b' ';
                    depth -= 1;
                    j += 2;
                    if depth == 0 {
                        break;
                    }
                    continue;
                }
                if s.as_bytes()[j] == b'/' && j + 1 < s.len() && s.as_bytes()[j + 1] == b'*' {
                    out[j] = b' ';
                    out[j + 1] = b' ';
                    depth += 1;
                    j += 2;
                    continue;
                }
                if s.as_bytes()[j] != b'\n' {
                    out[j] = b' ';
                }
                j += 1;
            }
            i = j;
            continue;
        }
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

/// w192a：跳过一串编译期日志语句（`print(...)` / `println(...)`，可带分号）及
/// 其后空白；返回停止处的字节位置（无日志语句时即 skip_trivia 的结果）。
fn skip_logging_stmts(s: &str, mut i: usize) -> usize {
    loop {
        let j = skip_trivia(s, i);
        if j >= s.len() {
            return j;
        }
        let Some((c, _)) = next_char(s, j) else { return j };
        if !is_ident_start(c) {
            return j;
        }
        let Some((w, after)) = read_word(s, j) else { return j };
        if w != "print" && w != "println" {
            return j;
        }
        let k = skip_trivia(s, after);
        if !s[k..].starts_with('(') {
            return j;
        }
        let Some(pclose) = find_matching(s, k, '(', ')') else { return j };
        let mut m = skip_trivia(s, pclose + 1);
        if m < s.len() && s[m..].starts_with(';') {
            m = skip_trivia(s, m + 1);
        }
        i = m;
    }
}

/// w192a（阶段 A1）：识别受限的 quote 绑定求值宏体：
/// `[print/println ...] [var|let] N (: Tokens)? = quote(C0) [;] [print/println ...] quote($N) [;]`
/// 命中时返回 C0 的模板项（即该宏的展开结果）。多 quote/控制流一律拒绝。
fn analyze_quote_binding(body: &str, params: &[String]) -> Option<Vec<MacroTplItem>> {
    let i = skip_logging_stmts(body, 0);
    if i >= body.len() {
        return None;
    }
    let (kw, after_kw) = read_word(body, i)?;
    if kw != "var" && kw != "let" {
        return None;
    }
    let j = skip_trivia(body, after_kw);
    let (name, after_name) = read_word(body, j)?;
    // 绑定名不得与宏形参同名：局部绑定会遮蔽形参，后续 `quote($N)` 的取值依赖
    // 局部变量而非形参 token，纯文本替换无法正确建模，保守不展开。
    if params.iter().any(|p| p == &name) {
        return None;
    }
    let mut j = skip_trivia(body, after_name);
    // 可选类型标注 `: Tokens`
    if body[j..].starts_with(':') {
        let k = skip_trivia(body, j + 1);
        let (ty, after_ty) = read_word(body, k)?;
        if ty != "Tokens" {
            return None;
        }
        j = skip_trivia(body, after_ty);
    }
    if !body[j..].starts_with('=') {
        return None;
    }
    let k = skip_trivia(body, j + 1);
    let (w, after_w) = read_word(body, k)?;
    if w != "quote" {
        return None;
    }
    let p = skip_trivia(body, after_w);
    if !body[p..].starts_with('(') {
        return None;
    }
    let qclose = find_matching(body, p, '(', ')')?;
    let content = &body[p + 1..qclose];
    if content.trim().is_empty() {
        return None;
    }
    // 绑定语句之后：可选分号 + 若干编译期日志，最后一条语句必须是 quote($N)。
    let mut m = skip_trivia(body, qclose + 1);
    if m < body.len() && body[m..].starts_with(';') {
        m = skip_trivia(body, m + 1);
    }
    m = skip_logging_stmts(body, m);
    if m >= body.len() {
        return None;
    }
    let (w2, after_w2) = read_word(body, m)?;
    if w2 != "quote" {
        return None;
    }
    let q2 = skip_trivia(body, after_w2);
    if !body[q2..].starts_with('(') {
        return None;
    }
    let q2close = find_matching(body, q2, '(', ')')?;
    let tail = skip_trivia(body, q2close + 1);
    let tail = body[tail..].trim();
    if !tail.is_empty() && tail != ";" {
        return None;
    }
    if body[q2 + 1..q2close].trim() != format!("${}", name) {
        return None;
    }
    parse_template(content.trim_start(), params)
}

/// w192a：宏体恰为一条顶层 `@Other(args)` 调用时取出宏名与各实参原文。
fn parse_top_level_macro_call(t: &str) -> Option<(String, Vec<String>)> {
    let rest = t.strip_prefix('@')?;
    let (name, after) = read_word(rest, 0)?;
    let k = skip_trivia(rest, after);
    if !rest[k..].starts_with('(') {
        return None;
    }
    let close = find_matching(rest, k, '(', ')')?;
    let tail = rest[close + 1..].trim();
    if !tail.is_empty() && tail != ";" {
        return None;
    }
    Some((name, split_top_level_args(&rest[k + 1..close])))
}

/// 按顶层逗号切分宏实参（跟踪括号/字面量/转义）。
fn split_top_level_args(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < text.len() {
        let Some((c, n)) = next_char(text, i) else { break };
        match c {
            '"' | '\'' => {
                i = skip_literal(text, i);
                continue;
            }
            '\\' => {
                let Some((_, n2)) = next_char(text, n) else { break };
                i = n2;
                continue;
            }
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                out.push(text[start..i].trim().to_string());
                start = n;
            }
            _ => {}
        }
        i = n;
    }
    let tail = text[start..].trim();
    if !tail.is_empty() {
        out.push(tail.to_string());
    }
    out
}

/// w195a：`before` 是否只由「形参别名绑定」与日志语句组成，例如
/// `let r = token` / `var t: Tokens = input; print(...)`。绑定右侧须是宏形参名。
fn is_param_alias_bindings(before: &str, params: &[String]) -> bool {
    let mut any = false;
    for raw in before.split([';', '\n']) {
        let stmt = raw.trim();
        if stmt.is_empty() {
            continue;
        }
        if is_logging_prefix(stmt) {
            continue;
        }
        let rest = if let Some(r) = stmt.strip_prefix("let ") {
            r
        } else if let Some(r) = stmt.strip_prefix("var ") {
            r
        } else {
            return false;
        };
        // `<name> [: Tokens] = <param>`
        let (lhs, rhs) = match rest.split_once('=') {
            Some(v) => v,
            None => return false,
        };
        let rhs = rhs.trim();
        if !params.iter().any(|p| p == rhs) {
            return false;
        }
        let name_ty = lhs.trim();
        let name = name_ty.split(':').next().unwrap_or("").trim();
        if name.is_empty() {
            return false;
        }
        any = true;
    }
    any
}

/// w184a：宏体中唯一 `quote` 之前的编译期日志语句（`print(...)` /
/// `println(...)`，可带分号）——可忽略，不影响展开产物。
fn is_logging_prefix(s: &str) -> bool {
    skip_logging_stmts(s, 0) >= s.len()
}

/// w184a：宏体是否调用 `X.pass()`（编译期判定通过的中止信号）。
fn body_contains_pass_abort(body: &str) -> bool {
    let mut i = 0usize;
    while i < body.len() {
        i = skip_trivia(body, i);
        if i >= body.len() {
            break;
        }
        let Some((c, n)) = next_char(body, i) else { break };
        if c == '"' || c == '\'' {
            i = skip_literal(body, i);
            continue;
        }
        if !is_ident_start(c) {
            i = n;
            continue;
        }
        let Some((w, after)) = read_word(body, i) else { break };
        if w == "pass" {
            let j = skip_trivia(body, after);
            if body[j..].starts_with('(') {
                // 向前找最近的显著字符，须为 `.`（成员调用 `Assert.pass()`）。
                let mut k = i;
                while k > 0 {
                    let prev = body[..k].chars().next_back().unwrap();
                    if prev.is_whitespace() {
                        k -= prev.len_utf8();
                        continue;
                    }
                    if prev == '.' {
                        return true;
                    }
                    break;
                }
            }
        }
        i = after;
    }
    false
}

/// 从宏体尾部找“最后一个语句表达式恰为某参数”的透传宏体。
fn find_last_param_expr(t: &str, params: &[String]) -> Option<usize> {
    let mut depth = 0i32;
    let mut last_sep = 0usize;
    for (idx, c) in t.char_indices() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ';' if depth == 0 => last_sep = idx + 1,
            _ => {}
        }
    }
    let tail = t[last_sep..].trim();
    params.iter().position(|p| p == tail)
}

/// w198a：从顶层 `class` 关键字位置收集一个类声明的原文。
///
/// `class_pos` 为关键字起点，`after_kw` 紧邻关键字之后。返回
/// `(类名, 含修饰符的原文, 声明结束后的字节位置)`。找不到类名或花括号时返回
/// `None`（调用方按普通 token 跳过）。
fn collect_class_decl(src: &str, class_pos: usize, after_kw: usize) -> Option<(String, String, usize)> {
    let (name, after_name) = read_word(src, skip_trivia(src, after_kw))?;
    // 找声明体开括号（中间可能有 `<: Visitor` 与泛型参数）。
    let mut k = after_name;
    while k < src.len() {
        k = skip_trivia(src, k);
        if k >= src.len() {
            return None;
        }
        let b = src.as_bytes()[k];
        if b == b'{' {
            break;
        }
        if b == b'"' || b == b'\'' {
            k = skip_literal(src, k);
            continue;
        }
        if b == b';' || b == b'}' {
            return None;
        }
        let (_, n) = next_char(src, k)?;
        k = n;
    }
    let close = find_matching(src, k, '{', '}')?;
    let start = class_decl_start(src, class_pos);
    Some((name, src[start..close + 1].to_string(), close + 1))
}

/// w198a：向前跳过紧邻类声明的修饰符（`public`/`open`/`sealed`/…），返回
/// 声明原文起点（用于保留修饰符）。
fn class_decl_start(src: &str, pos: usize) -> usize {
    let mut start = pos;
    loop {
        let mut s = start;
        while s > 0 && src.as_bytes()[s - 1].is_ascii_whitespace() {
            s -= 1;
        }
        let mut w = s;
        while w > 0 && (src.as_bytes()[w - 1].is_ascii_alphanumeric() || src.as_bytes()[w - 1] == b'_') {
            w -= 1;
        }
        let word = &src[w..s];
        if matches!(
            word,
            "public" | "open" | "sealed" | "abstract" | "private" | "internal" | "protected"
        ) {
            start = w;
        } else {
            break;
        }
    }
    start
}

/// 收集一批原始源码中的纯 quote 宏定义。
pub fn collect_macro_defs(sources: &[&str]) -> MacroDefs {
    let mut defs = MacroDefs::default();
    for (file_id, src) in sources.iter().enumerate() {
        // w196a：普通包（非宏包）的顶层函数供宏体编译期执行时内联调用；宏包
        // 自身定义在宏体中的普通函数同样收集（按包名 + 可见性取用）。
        if let Some(pkg0) = current_package_name(src) {
            collect_plain_funcs(src, &pkg0, &mut defs.plain_funcs);
        }
        let Some(pkg) = macro_package_name(src) else { continue };
        // w192a：记录本文件的 import 包路径（宏体内嵌套宏调用的可见性按定义点判定）。
        let mut file_imports: Vec<String> = collect_import_packages(src).into_iter().collect();
        file_imports.sort();
        // 记录本宏包的 `public import` 目标，供跨包宏名再导出的可见性判定。
        let reexp = public_import_packages(src);
        if !reexp.is_empty() {
            defs.pub_reexports
                .entry(pkg.clone())
                .or_default()
                .extend(reexp);
        }
        let mut i = 0usize;
        while i < src.len() {
            i = skip_trivia(src, i);
            if i >= src.len() {
                break;
            }
            let Some((c, n)) = next_char(src, i) else { break };
            if c == '"' || c == '\'' {
                i = skip_literal(src, i);
                continue;
            }
            if !is_ident_start(c) {
                i = n;
                continue;
            }
            let Some((w, after)) = read_word(src, i) else { break };
            if w == "class" {
                // w198a：收集顶层类定义原文（宏体执行程序按需并入）。
                if let Some((cname, csrc, cend)) = collect_class_decl(src, i, after) {
                    if !defs.classes.iter().any(|(n, _)| *n == cname) {
                        defs.classes.push((cname, csrc));
                    }
                    i = cend;
                    continue;
                }
                i = after;
                continue;
            }
            if w != "macro" {
                i = after;
                continue;
            }
            let j = skip_trivia(src, after);
            let Some((w2, after2)) = read_word(src, j) else {
                i = after;
                continue;
            };
            if w2 == "package" {
                i = after2;
                continue;
            }
            let name = w2;
            let k = skip_trivia(src, after2);
            if !src[k..].starts_with('(') {
                i = after2;
                continue;
            }
            let Some(pclose) = find_matching(src, k, '(', ')') else {
                i = after2;
                continue;
            };
            // 登记宏名（即使 body 不可静态展开也记录），供宏名可见性校验（14.2.5）。
            defs.decls.entry(name.clone()).or_default().push(MacroDecl {
                package: pkg.clone(),
                file_id,
            });
            let params = parse_param_names(&src[k + 1..pclose]);
            let mut m = skip_trivia(src, pclose + 1);
            // 可选返回类型 `: Tokens`
            if src[m..].starts_with(':') {
                while m < src.len() && !src[m..].starts_with('{') {
                    let Some((_, mm)) = next_char(src, m) else { break };
                    m = mm;
                }
                m = skip_trivia(src, m);
            }
            if !src[m..].starts_with('{') {
                i = after2;
                continue;
            }
            let Some(bclose) = find_matching(src, m, '{', '}') else {
                i = after2;
                continue;
            };
            let raw_body = &src[m + 1..bclose];
            // w196a：记录「编译期成功中止」宏（宏体调用 `.pass()`）。调用此类宏
            // 时整次编译在解析/校验前成功结束（官方 14.2.2(21)），因此不登记
            // 可展开宏体。
            let abort = body_contains_pass_abort(&strip_comments_to_spaces(raw_body));
            if abort {
                defs.abort_macros.insert(name.clone());
            }
            // w194a（阶段 B2a）：静态可规约的宏体沿用原形态；无法静态规约、但
            // 不是「编译期中止」的宏体登记为 `Eval`，在默认路径（wasmtime 可用）
            // 或 `--macro-eval` 下把宏体编译执行。执行不成功则回退到原行为
            //（不展开，留给语义层容忍），因此不会改变不支持形态的既有结果。
            let body = match analyze_macro_body(raw_body, &params) {
                Some(b) => Some(b),
                None if !abort && !raw_body.trim().is_empty() => Some(MacroBody::Eval),
                None => None,
            };
            if let Some(body) = body {
                defs.by_name.entry(name.clone()).or_default().push(MacroDef {
                    name: name.clone(),
                    params,
                    body,
                    raw_body: raw_body.to_string(),
                    package: pkg.clone(),
                    file_id,
                    imports: file_imports.clone(),
                });
            }
            i = bclose + 1;
        }
    }
    defs
}

/// w196a：收集一个文件内**顶层**（花括号深度 0）的普通 `func` 定义原文。
/// 供宏体编译期执行时，把宏体调用到的普通包函数一并编入生成的程序。
fn collect_plain_funcs(src: &str, pkg: &str, out: &mut Vec<PlainFunc>) {
    let Ok(toks) = crate::lexer::Lexer::new(src).collect::<Result<Vec<_>, _>>() else {
        return;
    };
    let mut depth = 0i32;
    let mut i = 0usize;
    while i < toks.len() {
        match &toks[i].1 {
            Token::LBrace => {
                depth += 1;
                i += 1;
                continue;
            }
            Token::RBrace => {
                depth -= 1;
                i += 1;
                continue;
            }
            _ => {}
        }
        if depth != 0 {
            i += 1;
            continue;
        }
        let is_func_word = matches!(&toks[i].1, Token::Func);
        if !is_func_word {
            i += 1;
            continue;
        }
        let is_public = i > 0 && matches!(&toks[i - 1].1, Token::Public);
        let Some(name) = toks.get(i + 1).and_then(|t| ident_text(src, t)) else {
            i += 1;
            continue;
        };
        let lp = i + 2;
        if !matches!(toks.get(lp).map(|t| &t.1), Some(Token::LParen)) {
            i += 1;
            continue;
        }
        let Some(close) = match_close(&toks, lp) else {
            i += 1;
            continue;
        };
        let params = src
            .get(toks[lp].2..toks[close].0)
            .unwrap_or("")
            .to_string();
        // 返回类型 `: T` 直到函数体 `{`。
        let mut j = close + 1;
        while j < toks.len() && !matches!(toks[j].1, Token::LBrace) {
            j += 1;
        }
        if j >= toks.len() {
            i += 1;
            continue;
        }
        let ret = src
            .get(toks[close].2..toks[j].0)
            .unwrap_or("")
            .trim()
            .trim_start_matches(':')
            .trim()
            .to_string();
        let Some(bclose) = match_close(&toks, j) else {
            i += 1;
            continue;
        };
        let body = src
            .get(toks[j].2..toks[bclose].0)
            .unwrap_or("")
            .to_string();
        // 同名同签名的重复定义（多文件）只保留第一份。
        if !out
            .iter()
            .any(|f| f.package == pkg && f.name == name && f.params == params)
        {
            out.push(PlainFunc {
                package: pkg.to_string(),
                name: name.to_string(),
                params,
                ret,
                body,
                is_public,
            });
        }
        i = bclose + 1;
    }
}

/// 单文件的宏包扫描结果。
#[derive(Default)]
struct MacroSrcScan {
    is_macro_pkg: bool,
    is_normal_pkg: bool,
    pkg: String,
    /// (宏名, 参数个数)
    defs: Vec<(String, usize)>,
    /// 宏名 -> 宏体外（不在 `quote(...)` 内）对 `@Name` 的调用名。
    calls: Vec<(String, Vec<String>)>,
    /// 导入路径首段（包名）。
    imports: Vec<String>,
    /// `public import` 的首段包名。
    pub_imports: Vec<String>,
    /// 定义语法 / 宏包规则违规文案（按出现顺序）。
    errors: Vec<String>,
}

/// 严格跳过空白与注释（修正索引：以当前位置判断 `//` / `/*`）。
fn macro_skip_trivia(s: &str, mut i: usize) -> usize {
    while i < s.len() {
        let Some((c, n)) = next_char(s, i) else { return i };
        if c.is_whitespace() {
            i = n;
            continue;
        }
        if s[i..].starts_with("//") {
            i = macro_skip_line(s, i);
            continue;
        }
        if s[i..].starts_with("/*") {
            let mut j = i + 2;
            let mut depth = 1i32;
            while j < s.len() && depth > 0 {
                if s[j..].starts_with("*/") {
                    depth -= 1;
                    j += 2;
                } else if s[j..].starts_with("/*") {
                    depth += 1;
                    j += 2;
                } else {
                    let Some((_, m)) = next_char(s, j) else { return s.len() };
                    j = m;
                }
            }
            i = j;
            continue;
        }
        return i;
    }
    i
}

/// 跳到行尾（含换行符）。
fn macro_skip_line(s: &str, mut i: usize) -> usize {
    while i < s.len() {
        if s.as_bytes()[i] == b'\n' {
            return i + 1;
        }
        i += 1;
    }
    s.len()
}

/// 严格括号配平：跳过字符串/注释，仅对 `open`/`close` 计数。
fn macro_find_matching(s: &str, open_idx: usize, open: char, close: char) -> Option<usize> {
    let mut i = open_idx;
    let mut depth = 0i32;
    while i < s.len() {
        if s[i..].starts_with("//") {
            i = macro_skip_line(s, i);
            continue;
        }
        if s[i..].starts_with("/*") {
            let mut j = i + 2;
            let mut d = 1i32;
            while j < s.len() && d > 0 {
                if s[j..].starts_with("*/") {
                    d -= 1;
                    j += 2;
                } else if s[j..].starts_with("/*") {
                    d += 1;
                    j += 2;
                } else {
                    let Some((_, m)) = next_char(s, j) else { return None };
                    j = m;
                }
            }
            i = j;
            continue;
        }
        let (c, n) = next_char(s, i)?;
        if c == '"' || c == '\'' {
            i = skip_literal(s, i);
            continue;
        }
        if c == open {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i = n;
    }
    None
}

/// 宏体花括号配平：`quote(...)` 整组按括号跳过（其内部花括号是 token，
/// 允许不平衡，如 `quote(func foo() {)`），避免误判宏体边界。
fn macro_find_body(s: &str, open_idx: usize) -> Option<usize> {
    let mut i = open_idx;
    let mut depth = 0i32;
    while i < s.len() {
        if s[i..].starts_with("//") {
            i = macro_skip_line(s, i);
            continue;
        }
        if s[i..].starts_with("/*") {
            let mut j = i + 2;
            let mut d = 1i32;
            while j < s.len() && d > 0 {
                if s[j..].starts_with("*/") {
                    d -= 1;
                    j += 2;
                } else if s[j..].starts_with("/*") {
                    d += 1;
                    j += 2;
                } else {
                    let Some((_, m)) = next_char(s, j) else { return None };
                    j = m;
                }
            }
            i = j;
            continue;
        }
        let (c, n) = next_char(s, i)?;
        if c == '"' || c == '\'' {
            i = skip_literal(s, i);
            continue;
        }
        if is_ident_start(c) {
            let (w, after) = read_word(s, i)?;
            if w == "quote" {
                let k = macro_skip_trivia(s, after);
                if s[k..].starts_with('(') {
                    let pc = macro_find_matching(s, k, '(', ')')?;
                    i = pc + 1;
                    continue;
                }
            }
            i = after;
            continue;
        }
        if c == '{' {
            depth += 1;
        } else if c == '}' {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i = n;
    }
    None
}

/// 宏体文本中、`quote(...)` 之外出现的 `@Name` 调用名（`\@` 转义不计）。
fn macro_body_outside_quote_calls(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < body.len() {
        if body[i..].starts_with("//") {
            i = macro_skip_line(body, i);
            continue;
        }
        if body[i..].starts_with("/*") {
            let mut j = i + 2;
            let mut d = 1i32;
            while j < body.len() && d > 0 {
                if body[j..].starts_with("*/") {
                    d -= 1;
                    j += 2;
                } else if body[j..].starts_with("/*") {
                    d += 1;
                    j += 2;
                } else {
                    let Some((_, m)) = next_char(body, j) else { return out };
                    j = m;
                }
            }
            i = j;
            continue;
        }
        let Some((c, n)) = next_char(body, i) else { break };
        if c == '"' || c == '\'' {
            i = skip_literal(body, i);
            continue;
        }
        if is_ident_start(c) {
            let Some((w, after)) = read_word(body, i) else { break };
            if w == "quote" {
                let k = macro_skip_trivia(body, after);
                if body[k..].starts_with('(') {
                    if let Some(pc) = macro_find_matching(body, k, '(', ')') {
                        i = pc + 1;
                        continue;
                    }
                }
            }
            i = after;
            continue;
        }
        if c == '@' && (i == 0 || body.as_bytes()[i - 1] != b'\\') {
            if let Some((name, after)) = read_word(body, i + 1) {
                out.push(name);
                i = after;
                continue;
            }
        }
        i = n;
    }
    out
}

/// w197a：宏体文本中、`quote(...)` 之外的 `assertParentContext("X")` 的 X。
/// 语义见 14.2.4(5)/14.2.4(7)：当前宏调用必须处于 X 的展开结果之中。
fn macro_body_assert_parent_contexts(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < body.len() {
        if body[i..].starts_with("//") {
            i = macro_skip_line(body, i);
            continue;
        }
        if body[i..].starts_with("/*") {
            let mut j = i + 2;
            let mut d = 1i32;
            while j < body.len() && d > 0 {
                if body[j..].starts_with("*/") {
                    d -= 1;
                    j += 2;
                } else if body[j..].starts_with("/*") {
                    d += 1;
                    j += 2;
                } else {
                    let Some((_, m)) = next_char(body, j) else { return out };
                    j = m;
                }
            }
            i = j;
            continue;
        }
        let Some((c, n)) = next_char(body, i) else { break };
        if c == '"' || c == '\'' {
            i = skip_literal(body, i);
            continue;
        }
        if is_ident_start(c) {
            let Some((w, after)) = read_word(body, i) else { break };
            if w == "quote" {
                let k = macro_skip_trivia(body, after);
                if body[k..].starts_with('(') {
                    if let Some(pc) = macro_find_matching(body, k, '(', ')') {
                        i = pc + 1;
                        continue;
                    }
                }
            }
            if w == "assertParentContext" {
                let k = macro_skip_trivia(body, after);
                if body[k..].starts_with('(') {
                    if let Some(pc) = macro_find_matching(body, k, '(', ')') {
                        if let Some(v) = literal_string_value(&body[k + 1..pc]) {
                            out.push(v);
                        }
                        i = pc + 1;
                        continue;
                    }
                }
            }
            i = after;
            continue;
        }
        i = n;
    }
    out
}

/// w197a：把一段形如 `"Outer"` / `'Outer'` 的字符串字面量取值为内容。
fn literal_string_value(s: &str) -> Option<String> {
    let t = s.trim();
    let mut ch = t.chars();
    let q = ch.next()?;
    if q != '"' && q != '\'' {
        return None;
    }
    if !t.ends_with(q) || t.len() < 2 {
        return None;
    }
    let inner = &t[q.len_utf8()..t.len() - q.len_utf8()];
    if inner.contains(q) {
        return None;
    }
    Some(crate::lexer::unescape_string(inner))
}

/// 严格解析首个包声明：返回 (是否宏包, 包名)。
/// 与 [`macro_package_name`] 不同，本函数正确跳过注释，避免把注释里出现的
/// “macro package” 误当成真实声明。
fn strict_package_kind(src: &str) -> (bool, Option<String>) {
    let mut i = 0usize;
    while i < src.len() {
        i = macro_skip_trivia(src, i);
        if i >= src.len() {
            return (false, None);
        }
        let Some((c, n)) = next_char(src, i) else { return (false, None) };
        if c == '"' || c == '\'' {
            i = skip_literal(src, i);
            continue;
        }
        if !is_ident_start(c) {
            i = n;
            continue;
        }
        let Some((w, after)) = read_word(src, i) else { return (false, None) };
        if w == "macro" {
            let j = macro_skip_trivia(src, after);
            if let Some((w2, after2)) = read_word(src, j) {
                if w2 == "package" {
                    let k = macro_skip_trivia(src, after2);
                    if let Some((pkg, _)) = read_word(src, k) {
                        return (true, Some(pkg));
                    }
                }
            }
            i = after;
            continue;
        }
        if w == "package" {
            let j = macro_skip_trivia(src, after);
            if let Some((pkg, _)) = read_word(src, j) {
                return (false, Some(pkg));
            }
            return (false, None);
        }
        i = after;
    }
    (false, None)
}

/// 扫描单个源文件的顶层宏定义与宏包声明。
fn scan_macro_source(src: &str) -> MacroSrcScan {
    let mut info = MacroSrcScan::default();
    let (pkg_is_macro, pkg_name) = strict_package_kind(src);
    if let Some(pkg) = pkg_name {
        if pkg_is_macro {
            info.is_macro_pkg = true;
        } else {
            info.is_normal_pkg = true;
        }
        info.pkg = pkg;
    }

    let mut i = 0usize;
    let mut depth = 0i32;
    let mut pending_public = false;
    while i < src.len() {
        i = macro_skip_trivia(src, i);
        if i >= src.len() {
            break;
        }
        let Some((c, n)) = next_char(src, i) else { break };
        if c == '"' || c == '\'' {
            i = skip_literal(src, i);
            continue;
        }
        if c == '{' {
            depth += 1;
            i = n;
            pending_public = false;
            continue;
        }
        if c == '}' {
            if depth > 0 {
                depth -= 1;
            }
            i = n;
            pending_public = false;
            continue;
        }
        if !is_ident_start(c) {
            i = n;
            continue;
        }
        let Some((w, after)) = read_word(src, i) else { break };
        if depth > 0 {
            i = after;
            continue;
        }
        match w.as_str() {
            "public" => {
                pending_public = true;
                i = after;
            }
            "internal" | "private" | "protected" | "open" | "abstract" | "sealed"
            | "unsafe" | "static" | "foreign" | "mut" => {
                pending_public = false;
                i = after;
            }
            "package" => {
                i = macro_skip_line(src, after);
                pending_public = false;
            }
            "macro" => {
                let j = macro_skip_trivia(src, after);
                let Some((w2, after2)) = read_word(src, j) else {
                    if info.is_macro_pkg {
                        info.errors
                            .push("宏定义缺少宏名（14.2.1(1)）".to_string());
                    }
                    i = after;
                    pending_public = false;
                    continue;
                };
                if w2 == "package" {
                    i = macro_skip_line(src, after2);
                    pending_public = false;
                    continue;
                }
                if info.is_normal_pkg {
                    info.errors.push(format!(
                        "宏声明必须定义在宏包（macro package）中（14.2.1）：'{}'",
                        w2
                    ));
                } else if info.is_macro_pkg && !pending_public {
                    info.errors.push(format!(
                        "宏定义必须以 'public' 修饰（14.2.1(1)）：'{}'",
                        w2
                    ));
                }
                let name = w2;
                let k = macro_skip_trivia(src, after2);
                if !src[k..].starts_with('(') {
                    if info.is_macro_pkg {
                        info.errors.push(format!(
                            "宏定义必须在宏名后提供参数列表（14.2.1(1)）：'{}'",
                            name
                        ));
                    }
                    i = after2;
                    pending_public = false;
                    continue;
                }
                let Some(pclose) = macro_find_matching(src, k, '(', ')') else {
                    if info.is_macro_pkg {
                        info.errors.push(format!(
                            "宏定义参数列表括号不匹配（14.2.1(1)）：'{}'",
                            name
                        ));
                    }
                    break;
                };
                let params = parse_param_names(&src[k + 1..pclose]);
                let arity = params.len();
                if info.is_macro_pkg {
                    if arity == 0 {
                        info.errors.push(format!(
                            "宏定义参数列表不能为空（14.2.1(1)）：'{}'",
                            name
                        ));
                    }
                    if arity > 2 {
                        info.errors.push(format!(
                            "宏定义参数不能超过 2 个（14.2.1(1)）：'{}'",
                            name
                        ));
                    }
                }
                let mut m = macro_skip_trivia(src, pclose + 1);
                if src[m..].starts_with(':') {
                    while m < src.len()
                        && !src[m..].starts_with('{')
                        && !src[m..].starts_with('=')
                        && !src[m..].starts_with(';')
                        && !src[m..].starts_with('\n')
                    {
                        let Some((cc, mm)) = next_char(src, m) else { break };
                        if cc == '"' || cc == '\'' {
                            m = skip_literal(src, m);
                            continue;
                        }
                        m = mm;
                    }
                    m = macro_skip_trivia(src, m);
                }
                if src[m..].starts_with('{') {
                    match macro_find_body(src, m) {
                        Some(bclose) => {
                            if info.is_macro_pkg {
                                info.defs.push((name.clone(), arity));
                                info.calls.push((
                                    name,
                                    macro_body_outside_quote_calls(&src[m + 1..bclose]),
                                ));
                            }
                            i = bclose + 1;
                        }
                        None => {
                            if info.is_macro_pkg {
                                info.errors.push(format!(
                                    "宏定义体括号不匹配（14.2.1(1)）：'{}'",
                                    name
                                ));
                            }
                            break;
                        }
                    }
                } else if src[m..].starts_with('=') {
                    if info.is_macro_pkg {
                        info.errors.push(format!(
                            "宏定义体必须以 {{ ... }} 给出（14.2.1(1)）：'{}'",
                            name
                        ));
                    }
                    i = macro_skip_line(src, m);
                } else {
                    if info.is_macro_pkg {
                        info.errors.push(format!(
                            "宏定义缺少函数体（14.2.1(1)）：'{}'",
                            name
                        ));
                    }
                    i = pclose + 1;
                }
                pending_public = false;
            }
            "import" => {
                let mut k = macro_skip_trivia(src, after);
                let mut first = String::new();
                if let Some((w2, after2)) = read_word(src, k) {
                    first = w2;
                    k = after2;
                }
                if !first.is_empty() {
                    info.imports.push(first.clone());
                    if pending_public {
                        info.pub_imports.push(first);
                    }
                }
                i = macro_skip_line(src, k);
                pending_public = false;
            }
            "class" | "struct" | "enum" | "interface" | "func" | "var" | "let"
            | "const" | "type" | "extend" | "init" | "operator" => {
                if info.is_macro_pkg && pending_public {
                    info.errors.push(format!(
                        "宏包内不得以 public 声明非宏（14.2.1(9)）：'{}'",
                        w
                    ));
                }
                pending_public = false;
                i = after;
            }
            _ => {
                pending_public = false;
                i = after;
            }
        }
    }
    info
}

/// 严格宏定义 / 宏包规则校验（14.2.1/14.2.4/14.2.5）。
///
/// 仅对**静态可判定**的宏包 aux 违规建模（显式多文件编译单元）：
/// - 宏定义语法：`public` 修饰、宏名、参数列表 1..=2 个、宏体须为 `{ ... }`；
/// - 宏包规则：宏包内 `public` 只能修饰宏（`public import` 除外）；
///   非宏包 `package` 文件不得定义宏；非宏包文件的 `public import` 不得指向本
///   编译单元内的宏包；
/// - 同包同名同参数个数的重复宏签名；
/// - 同包宏调用（14.2.5(2)：宏的定义与调用不能在同一包，递归除外）；
/// - 宏包之间 `import` 成环。
///
/// 运行时/展开期类违规（assertParentContext、无限递归展开等）不在此判定。
pub fn validate_macro_definitions(sources: &[&str]) -> Result<(), String> {
    if !sources.iter().any(|s| s.contains("macro")) {
        return Ok(());
    }
    let infos: Vec<MacroSrcScan> = sources.iter().map(|s| scan_macro_source(s)).collect();

    // 1. 单文件内违规（按源文件顺序）。
    let mut errors: Vec<String> = Vec::new();
    for info in &infos {
        errors.extend(info.errors.iter().cloned());
    }

    let macro_pkgs: std::collections::BTreeSet<String> = infos
        .iter()
        .filter(|i| i.is_macro_pkg)
        .map(|i| i.pkg.clone())
        .collect();

    // 2. 非宏包文件的 public import 指向本单元宏包。
    for info in &infos {
        if !info.is_macro_pkg {
            for p in &info.pub_imports {
                if macro_pkgs.contains(p) {
                    errors.push(format!(
                        "非宏包文件不得 public import 宏包（14.2.5）：'{}'",
                        p
                    ));
                }
            }
        }
    }

    // 3. 同包同名同参数个数的重复宏签名。
    let mut sig_count: std::collections::BTreeMap<(String, String, usize), usize> =
        std::collections::BTreeMap::new();
    for info in &infos {
        if info.is_macro_pkg {
            for (name, arity) in &info.defs {
                *sig_count
                    .entry((info.pkg.clone(), name.clone(), *arity))
                    .or_insert(0) += 1;
            }
        }
    }
    for ((pkg, name, arity), count) in &sig_count {
        if *count > 1 {
            errors.push(format!(
                "宏 '{}' 在宏包 '{}' 中重复定义（参数数 {}）（14.2.5）",
                name, pkg, arity
            ));
        }
    }

    // 4. 同包宏调用（定义与调用不能同包；递归调用亦属此列）。
    let mut pkg_defs: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> =
        std::collections::BTreeMap::new();
    for info in &infos {
        if info.is_macro_pkg {
            pkg_defs
                .entry(info.pkg.clone())
                .or_default()
                .extend(info.defs.iter().map(|(n, _)| n.clone()));
        }
    }
    for info in &infos {
        if !info.is_macro_pkg {
            continue;
        }
        let Some(same) = pkg_defs.get(&info.pkg) else { continue };
        for (def_name, calls) in &info.calls {
            for call in calls {
                if same.contains(call) {
                    errors.push(format!(
                        "宏的定义与调用不能位于同一包（14.2.5(2)）：'{}' -> @{}",
                        def_name, call
                    ));
                }
            }
        }
    }

    // 5. 宏包 import 成环。
    let mut graph: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> =
        std::collections::BTreeMap::new();
    for p in &macro_pkgs {
        graph.insert(p.clone(), std::collections::BTreeSet::new());
    }
    for info in &infos {
        if info.is_macro_pkg {
            for im in &info.imports {
                if macro_pkgs.contains(im) && im != &info.pkg {
                    graph.entry(info.pkg.clone()).or_default().insert(im.clone());
                }
            }
        }
    }
    fn has_cycle(
        node: &str,
        graph: &std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,
        color: &mut std::collections::BTreeMap<String, u8>,
    ) -> bool {
        color.insert(node.to_string(), 1);
        if let Some(nexts) = graph.get(node) {
            for nxt in nexts {
                match color.get(nxt).copied().unwrap_or(0) {
                    1 => return true,
                    0 => {
                        if has_cycle(nxt, graph, color) {
                            return true;
                        }
                    }
                    _ => {}
                }
            }
        }
        color.insert(node.to_string(), 2);
        false
    }
    let mut color: std::collections::BTreeMap<String, u8> = std::collections::BTreeMap::new();
    let mut cyclic = false;
    for p in graph.keys() {
        if color.get(p).copied().unwrap_or(0) == 0 && has_cycle(p, &graph, &mut color) {
            cyclic = true;
            break;
        }
    }
    if cyclic {
        errors.push("宏包之间存在循环 import 依赖（14.2.5）".to_string());
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

// ---------- 宏名可见性校验（14.2.5） ----------

/// 从单行源码抽取 `import` 的路径（已去除 `public/internal/private` 修饰与
/// `as 别名`）。返回如 `a.b.*` / `a.b.c` 的模块路径。
fn import_path_of(line: &str) -> Option<String> {
    let toks: Vec<&str> = line.split_whitespace().collect();
    let kw = toks.iter().position(|t| *t == "import")?;
    if kw > 1 {
        return None;
    }
    let path = toks.get(kw + 1)?;
    let path = path.trim_end_matches(';');
    if path.is_empty() {
        None
    } else {
        Some(path.to_string())
    }
}

/// 把模块路径加入可见包集合：去掉尾部 `.*`，并额外加入其父路径
/// （`a.b.Name` 可能是包 `a.b` 的成员，父路径 `a.b` 一并视为可见——偏宽松，
/// 避免漏判导致的误拒）。
fn add_pkg_path(path: &str, set: &mut std::collections::HashSet<String>) {
    let p = path.strip_suffix(".*").unwrap_or(path);
    if p.is_empty() {
        return;
    }
    set.insert(p.to_string());
    if let Some((par, _)) = p.rsplit_once('.') {
        if !par.is_empty() {
            set.insert(par.to_string());
        }
    }
}

/// 收集源码中所有可见 import 的包路径。
fn collect_import_packages(src: &str) -> std::collections::HashSet<String> {
    let mut set = std::collections::HashSet::new();
    for line in src.lines() {
        if let Some(path) = import_path_of(line.trim()) {
            add_pkg_path(&path, &mut set);
        }
    }
    set
}

/// 收集源码中 `public import` 的目标包（供宏包再导出登记）。
fn public_import_packages(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in src.lines() {
        let t = line.trim();
        let toks: Vec<&str> = t.split_whitespace().collect();
        if toks.first() == Some(&"public") && toks.get(1) == Some(&"import") {
            let mut set = std::collections::HashSet::new();
            if let Some(path) = import_path_of(t) {
                add_pkg_path(&path, &mut set);
            }
            out.extend(set);
        }
    }
    out
}

/// 当前文件的包名：`macro package X` 或 `package X`；无则空。
fn current_package_name(src: &str) -> Option<String> {
    if let Some(p) = macro_package_name(src) {
        return Some(p);
    }
    for line in src.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("package ") {
            if let Some((name, _)) = read_word(rest.trim(), 0) {
                return Some(name);
            }
        }
    }
    None
}

/// 给定初始包集合，按宏包 `public import` 关系求传递闭包。
fn close_public_reexports(
    mut set: std::collections::HashSet<String>,
    defs: &MacroDefs,
) -> std::collections::HashSet<String> {
    loop {
        let mut added = false;
        let cur: Vec<String> = set.iter().cloned().collect();
        for p in cur {
            if let Some(targets) = defs.pub_reexports.get(&p) {
                for t in targets {
                    let before = set.len();
                    add_pkg_path(t, &mut set);
                    if set.len() != before {
                        added = true;
                    }
                }
            }
        }
        if !added {
            break;
        }
    }
    set
}

/// 宏名可见性校验（14.2.5(3)、14.2.5(7)）：调用点 `@M` / `@pkg.M` 必须能看到
/// 宏定义；`defs` 中存在同名宏但本文件不可见时按 cjc 报 `undeclared identifier`。
///
/// 只对**静态可判定**的情况建模：`defs` 中确实存在该用户宏（说明其曾在编译
/// 单元某宏包中定义），但本文件既未 import 其包、也未经 public 再导出链看到，
/// 且非同文件/同包定义。std 内建宏不在 `defs` 中，故不受影响。
pub fn validate_macro_visibility(
    src: &str,
    defs: &MacroDefs,
    file_id: usize,
) -> Result<(), String> {
    if defs.is_empty() || !src.contains('@') {
        return Ok(());
    }
    let cur_pkg = current_package_name(src).unwrap_or_default();
    let mut vis = collect_import_packages(src);
    if !cur_pkg.is_empty() {
        vis.insert(cur_pkg);
    }
    let vis = close_public_reexports(vis, defs);

    let lexer = crate::lexer::Lexer::new(src);
    let tokens: Vec<(usize, Token, usize)> = match lexer.collect::<Result<Vec<_>, _>>() {
        Ok(t) => t,
        Err(_) => return Ok(()),
    };
    let mut i = 0usize;
    while i < tokens.len() {
        if !matches!(&tokens[i].1, Token::At)
            || (i > 0 && matches!(&tokens[i - 1].1, Token::Backslash))
        {
            i += 1;
            continue;
        }
        // 宏名：`Ident ('.' Ident)*`
        let mut segs: Vec<String> = Vec::new();
        let mut j = i + 1;
        if let Some(n) = tokens.get(j).and_then(|t| ident_text(src, t)) {
            segs.push(n.to_string());
            j += 1;
            while matches!(tokens.get(j).map(|t| &t.1), Some(Token::Dot))
                && tokens
                    .get(j + 1)
                    .and_then(|t| ident_text(src, t))
                    .is_some()
            {
                if let Some(n) = tokens.get(j + 1).and_then(|t| ident_text(src, t)) {
                    segs.push(n.to_string());
                }
                j += 2;
            }
        }
        if segs.is_empty() {
            i += 1;
            continue;
        }
        let name = segs.last().unwrap().clone();
        let end_byte = tokens.get(j.saturating_sub(1)).map(|t| t.2).unwrap_or(tokens[i].2);
        let start_byte = tokens[i].0;
        if segs.len() >= 2 {
            // 限定名 `@pkg.M`：pkg 须可见，且 M 须在 pkg（或其公开再导出闭包）中定义。
            let pkg = segs[..segs.len() - 1].join(".");
            if vis.contains(&pkg) {
                let mut pkg_closure = std::collections::HashSet::new();
                pkg_closure.insert(pkg.clone());
                let pkg_closure = close_public_reexports(pkg_closure, defs);
                let reachable = defs
                    .decls
                    .get(&name)
                    .map(|c| c.iter().any(|d| pkg_closure.contains(&d.package)))
                    .unwrap_or(true);
                if !reachable {
                    return Err(format!(
                        "语法错误: 未声明的宏名 '{}'（@{}：宏包 {} 未导出该宏）",
                        name, pkg, pkg
                    ));
                }
            }
        } else if let Some(cands) = defs.decls.get(&name) {
            // 非限定 `@M`：同名用户宏至少有一个对本文件可见。
            let visible = cands.iter().any(|d| {
                d.file_id == file_id || d.package.is_empty() || vis.contains(&d.package)
            });
            if !visible {
                let _ = (start_byte, end_byte);
                return Err(format!("语法错误: 未声明的宏名 '{}'", name));
            }
        }
        i = j.max(i + 1);
    }
    Ok(())
}

// ---------- 调用点 token 展开 ----------

fn match_close(tokens: &[(usize, Token, usize)], start: usize) -> Option<usize> {
    // 按括号种类配平；`\X` 是宏 token 转义（`\(` / `\)` 等），按字面量处理。
    let mut stack: Vec<u8> = Vec::new();
    let mut i = start;
    while i < tokens.len() {
        match &tokens[i].1 {
            Token::Backslash => {
                i += 2;
                continue;
            }
            Token::LParen => stack.push(b'('),
            Token::LBracket => stack.push(b'['),
            Token::LBrace => stack.push(b'{'),
            Token::RParen => {
                if stack.pop()? != b'(' {
                    return None;
                }
            }
            Token::RBracket => {
                if stack.pop()? != b'[' {
                    return None;
                }
            }
            Token::RBrace => {
                if stack.pop()? != b'{' {
                    return None;
                }
            }
            _ => {}
        }
        if stack.is_empty() {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// 在 [lo, hi) 范围内按顶层逗号切分实参组。
fn split_groups(tokens: &[(usize, Token, usize)], lo: usize, hi: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = lo;
    let mut i = lo;
    while i < hi {
        match &tokens[i].1 {
            Token::Backslash => {
                i += 2;
                continue;
            }
            Token::LParen | Token::LBracket | Token::LBrace => depth += 1,
            Token::RParen | Token::RBracket | Token::RBrace => depth -= 1,
            Token::Comma if depth == 0 => {
                if i > start {
                    out.push((start, i));
                }
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if hi > start {
        out.push((start, hi));
    }
    out
}

fn tokens_text(src: &str, tokens: &[(usize, Token, usize)], lo: usize, hi: usize) -> String {
    if hi <= lo || hi > tokens.len() {
        return String::new();
    }
    src[tokens[lo].0..tokens[hi - 1].2].to_string()
}

fn has_newline_between(src: &str, prev_end: usize, cur_start: usize) -> bool {
    if cur_start <= prev_end || cur_start > src.len() {
        return false;
    }
    src[prev_end..cur_start].contains('\n')
}

/// 无括号宏输入是否可能是声明（14.2.2(14) 的声明集合）。
fn is_decl_start(tok: &Token) -> bool {
    matches!(
        tok,
        Token::Func
            | Token::Class
            | Token::Struct
            | Token::Enum
            | Token::Interface
            | Token::Extend
            | Token::Static
            | Token::Operator
            | Token::Prop
            | Token::Var
            | Token::Let
            | Token::Const
            | Token::Mut
            | Token::Public
            | Token::Private
            | Token::Protected
            | Token::Open
            | Token::Abstract
            | Token::Sealed
            | Token::Unsafe
            | Token::Foreign
            | Token::Init
    )
}

/// 求无括号宏输入的 token 结束下标（不含）与结束字节。
fn decl_input_end(
    tokens: &[(usize, Token, usize)],
    j: usize,
    src: &str,
    _defs: &MacroDefs,
) -> Option<(usize, usize)> {
    if j >= tokens.len() {
        return None;
    }
    // 嵌套宏输入：其完整调用范围作为输入原文（后续展开轮再处理内层）。
    if matches!(&tokens[j].1, Token::At) {
        return invocation_extent(tokens, j, src);
    }
    // 类型体内的主构造函数声明：`Ident(...) { ... }`（如 `@addModif[public]
    // wrapped5() {}`）。要求后面必须跟 `{` 体，避免把 `@compile foo()` 这类
    // 非法无括号输入（函数调用）误展开。
    if matches!(&tokens[j].1, Token::Ident(_))
        && matches!(tokens.get(j + 1).map(|t| &t.1), Some(Token::LParen))
    {
        let r = match_close(tokens, j + 1)?;
        if matches!(tokens.get(r + 1).map(|t| &t.1), Some(Token::LBrace)) {
            let b = match_close(tokens, r + 1)?;
            return Some((b + 1, tokens[b].2));
        }
        return None;
    }
    if !is_decl_start(&tokens[j].1) {
        return None;
    }
    let mut k = j;
    let mut depth = 0i32;
    while k < tokens.len() {
        match &tokens[k].1 {
            Token::LParen | Token::LBracket | Token::LBrace => depth += 1,
            Token::RParen | Token::RBracket => depth -= 1,
            Token::RBrace => {
                depth -= 1;
                if depth == 0 {
                    k += 1;
                    break;
                }
            }
            Token::Semicolon if depth == 0 => {
                k += 1;
                break;
            }
            _ => {}
        }
        if k > j && depth == 0 && has_newline_between(src, tokens[k - 1].2, tokens[k].0) {
            break;
        }
        k += 1;
    }
    if k <= j {
        return None;
    }
    Some((k, tokens[k - 1].2))
}

/// 求一个宏调用（`@Name[attr](args)` 或无括号形态）的结束下标与字节。
fn invocation_extent(
    tokens: &[(usize, Token, usize)],
    i: usize,
    src: &str,
) -> Option<(usize, usize)> {
    let mut j = i + 2;
    while matches!(tokens.get(j).map(|t| &t.1), Some(Token::LBracket)) {
        j = match_close(tokens, j)? + 1;
    }
    if matches!(tokens.get(j).map(|t| &t.1), Some(Token::LParen)) {
        let r = match_close(tokens, j)?;
        return Some((r + 1, tokens[r].2));
    }
    // 无括号：输入范围为后随声明；仅用于嵌套输入，故要求后随声明。
    let (next, end) = decl_input_end(tokens, j, src, &MacroDefs::default())?;
    Some((next, end))
}

fn import_visible(src: &str, package: &str, name: &str) -> bool {
    for line in src.lines() {
        let s = line.trim();
        let rest = if let Some(r) = s.strip_prefix("import") {
            r
        } else if let Some(r) = s.strip_prefix("public import") {
            r
        } else {
            continue;
        };
        if rest.contains(&format!("{}.*", package)) {
            return true;
        }
        if rest.contains(&format!("{}.{}", package, name)) {
            return true;
        }
    }
    false
}

/// 二期只做**声明位**展开：展开产物必须以声明关键字或嵌套宏 `@` 开头
/// （允许前导空白/分号）。表达式位（如返回字面量的 `@Inner(3)`、`@check(...)`
/// 的块表达式）保持第一期的语法容忍，避免语义层未覆盖的表达式形态被提前拒绝。
fn is_decl_expansion(text: &str) -> bool {
    let mut t = text.trim_start();
    while let Some(rest) = t.strip_prefix(';') {
        t = rest.trim_start();
    }
    if t.starts_with('@') {
        return true;
    }
    let word: String = t
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    // 主构造函数声明（`Test() { ... }` / `wrapped5() {}`）：`Ident [<...>] (`
    if !word.is_empty() && word.chars().next().is_some_and(|c| c == '_' || c.is_alphabetic()) {
        let rest = t[word.len()..].trim_start();
        let rest = if rest.starts_with('<') {
            // 跳过类型参数
            let mut depth = 0i32;
            let mut idx = 0usize;
            for (ci, c) in rest.char_indices() {
                match c {
                    '<' => depth += 1,
                    '>' => {
                        depth -= 1;
                        if depth == 0 {
                            idx = ci + c.len_utf8();
                            break;
                        }
                    }
                    _ => {}
                }
            }
            rest[idx..].trim_start()
        } else {
            rest
        };
        if rest.starts_with('(') {
            return true;
        }
    }
    matches!(
        word.as_str(),
        "func"
            | "class"
            | "struct"
            | "enum"
            | "interface"
            | "extend"
            | "static"
            | "operator"
            | "prop"
            | "var"
            | "let"
            | "const"
            | "mut"
            | "public"
            | "private"
            | "protected"
            | "open"
            | "abstract"
            | "sealed"
            | "unsafe"
            | "foreign"
            | "init"
            | "macro"
    )
}

/// w184a：表达式位展开产物是否为「单一表达式」。
///
/// 拒绝：空串、顶层 `;`（语句序列）、以 `{` 开头的块、以 return/throw/let/var
/// 等语句关键字开头的产物。此类产物由语义层在未展开时按 Expr::Macro 容忍，
/// 提前展开会产生与 cjc 不一致的伪语义错误。
fn is_simple_expr_expansion(text: &str) -> bool {
    let t = text.trim();
    // w191a：单个「尾随」分号不改变产物的表达式性质。宏 quote 里常显式写
    // 终止符（`quote("str";)`），展开到 `let x = @M()` 时该分号恰作语句终结，
    // 仍是单一表达式（14.1 a07_02）。内部顶层 `;`（语句序列）仍在下方拒绝。
    let t = t.strip_suffix(';').map(str::trim_end).unwrap_or(t);
    if t.is_empty() || t.starts_with('{') {
        return false;
    }
    let first_word: String = t
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    if matches!(
        first_word.as_str(),
        "return" | "throw" | "break" | "continue" | "let" | "var" | "if" | "for" | "while" | "match" | "try"
    ) {
        return false;
    }
    // 顶层语句分隔符 `;`（字符串字面量内的分号不算）。
    let mut depth = 0i32;
    let mut chars = t.char_indices().peekable();
    while let Some((_, c)) = chars.next() {
        match c {
            '"' | '\'' => {
                let quote = c;
                while let Some((_, c2)) = chars.next() {
                    if c2 == '\\' {
                        chars.next();
                    } else if c2 == quote {
                        break;
                    }
                }
            }
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            '{' => depth += 1,
            '}' => depth -= 1,
            ';' if depth == 0 => {
                return false;
            }
            _ => {}
        }
    }
    true
}

fn def_visible(def: &MacroDef, name: &str, file_id: usize, src: &str) -> bool {
    def.file_id == file_id || def.package.is_empty() || import_visible(src, &def.package, name)
}

/// w192a：嵌套宏（宏体内直接调用的宏）在**定义点**的可见性：同文件、或定义宏
/// 所在文件的 import 能到达其宏包（14.2.5(2)(6)：宏体在宏包内编译执行）。
fn nested_def_visible(cand: &MacroDef, def: &MacroDef) -> bool {
    cand.file_id == def.file_id
        || cand.package.is_empty()
        || cand.package == def.package
        || def.imports.iter().any(|p| p == &cand.package)
}

/// w192a：受限递归深度，防止宏体顶层 `@Other` 链自递归无限展开（14.2.4(11)）。
const MAX_NESTED_MACRO_DEPTH: usize = 8;

/// 把宏体中的实参原文按**当前宏**的形参替换为实参 token 文本：
/// 仅接受「整个实参就是某个形参」或「不含 `$`/不引用任何形参的纯字面 token 序列」；
/// 其余（如 `x + 1`、`$(...)`）需要 Tokens 运算，返回 None（不展开）。
fn render_body_arg(text: &str, params: &[String], args: &[String]) -> Option<String> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    if let Some(idx) = params.iter().position(|p| p == t) {
        return args.get(idx).cloned();
    }
    if t.contains('$') || contains_param_ident(t, params) {
        return None;
    }
    Some(t.to_string())
}

/// 文本中是否出现任一形参标识符（跳过字面量/注释）。
fn contains_param_ident(text: &str, params: &[String]) -> bool {
    let mut i = 0usize;
    while i < text.len() {
        i = skip_trivia(text, i);
        if i >= text.len() {
            break;
        }
        let Some((c, n)) = next_char(text, i) else { break };
        if c == '"' || c == '\'' {
            i = skip_literal(text, i);
            continue;
        }
        if is_ident_start(c) {
            let Some((w, after)) = read_word(text, i) else { break };
            if params.iter().any(|p| p == &w) {
                return true;
            }
            i = after;
            continue;
        }
        i = n;
    }
    false
}

/// w193a（阶段 B1）：把纯 quote 模板下沉为可执行的仓颉程序源码。
///
/// `Tokens` 用自身 token 文本表示；模板中的字面项变成字符串字面量，`$param`
/// 变成对应形参的 `.text`。程序 `main()` 以 `<字节长度>\n<原文>` 协议打印结果，
/// 供宿主 `macro_runtime::run_program` 取回。
fn build_eval_program(items: &[MacroTplItem], args: &[String]) -> Option<String> {
    fn append(expr: &mut String, part: &str) {
        if !expr.is_empty() {
            expr.push_str(" + ");
        }
        expr.push_str(part);
    }
    let mut expr = String::new();
    for it in items {
        match it {
            MacroTplItem::Lit { gap, text } => {
                append(&mut expr, &crate::macro_runtime::cj_string_literal(gap));
                append(&mut expr, &crate::macro_runtime::cj_string_literal(text));
            }
            MacroTplItem::Param { gap, index } => {
                args.get(*index)?;
                append(&mut expr, &crate::macro_runtime::cj_string_literal(gap));
                append(&mut expr, &format!("p{}.text", index));
            }
        }
    }
    if expr.is_empty() {
        expr.push_str("\"\"");
    }
    let params = (0..args.len())
        .map(|i| format!("p{}: Tokens", i))
        .collect::<Vec<_>>()
        .join(", ");
    let call_args = args
        .iter()
        .map(|a| format!("Tokens({})", crate::macro_runtime::cj_string_literal(a)))
        .collect::<Vec<_>>()
        .join(", ");
    Some(format!(
        "public class Tokens {{\n    public var text: String\n    public init(t: String) {{ this.text = t }}\n}}\n\nfunc __cjwasm_macro_eval({params}): Tokens {{\n    return Tokens({expr})\n}}\n\nmain() {{\n    let r = __cjwasm_macro_eval({call_args})\n    let s = r.text\n    println(s.size.toString())\n    print(s)\n}}\n"
    ))
}

/// w193a（阶段 B1，`--macro-eval`）：经「编译为 wasm + 宿主执行」得到模板展开文本。
///
/// 仅当实验开关打开时执行；任何失败都返回 `None`，由调用方回退到既有文本展开，
/// 因此默认路径与实验路径的输出保持一致。
fn eval_template_via_wasm(items: &[MacroTplItem], args: &[String]) -> Option<String> {
    // 模板宏体只在显式 `--macro-eval` 下走执行路径；默认路径继续文本拼接，
    // 保证既有探针/基准逐字节不变（w194a）。
    if !crate::macro_runtime::forced() {
        return None;
    }
    let program = build_eval_program(items, args)?;
    let out = crate::macro_runtime::run_program(&program)?;
    // 返回的词法单元重新接入展开流程前先做词法校验（与文本展开同样的 token 序列）。
    crate::macro_runtime::Tokens::parse(&out)?;
    Some(out)
}

/// w194a（阶段 B2a）：把「含逻辑的宏体」翻译成可执行仓颉程序所需的类型前置。
///
/// `Tokens` 以源码文本 + token 数 + **逐 token 文本数组**表示；`+` 以单个空格
/// 分隔拼接文本并合并 token 数组（空格不会合并或拆分已有 token，因此重新词法
/// 后得到同样的词法单元序列）。`size` 为 token 数，`toString()` 返回源码文本；
/// `tokenAt(i)` 取第 i 个词法单元（w196a：宏体 `x[i]` / `x[i].toTokens()`）。
/// `Token(kind)` / `Token(kind, text)` / `Tokens()` 与 `quote(...)` 由翻译器静态
/// 改写，因此这里只需最小运行时表示。
const EVAL_PRELUDE: &str = r#"func __cjwasm_concat(a: Array<String>, b: Array<String>): Array<String> {
    var r = Array<String>(a.size + b.size, repeat: "")
    for (i in 0..a.size) { r[i] = a[i] }
    for (i in 0..b.size) { r[a.size + i] = b[i] }
    return r
}

enum TokenKind {
    DOT | COMMA | COLON | SEMI | LPAREN | RPAREN | LSQUARE | RSQUARE | AT | DOLLAR | QUEST
    | ASSIGN | VAR | LET | ADD | SUB | MUL | DIV | MOD
    | INT64 | INT32 | INT16 | INT8 | FLOAT64
    | IDENTIFIER | INTEGER_LITERAL | FLOAT_LITERAL
    | OTHER
}

func __cjwasm_is_letter(s: String): Bool {
    let c = s[0..1]
    return (c >= "a" && c <= "z") || (c >= "A" && c <= "Z") || c == "_"
}
func __cjwasm_is_digit(s: String): Bool {
    let c = s[0..1]
    return c == "0" || c == "1" || c == "2" || c == "3" || c == "4" || c == "5" || c == "6" || c == "7" || c == "8" || c == "9"
}
func __cjwasm_is_number(s: String): Bool {
    if (s.size == 0) { return false }
    if (s[0..1] == "-") {
        if (s.size < 2) { return false }
        return __cjwasm_is_digit(s[1..s.size])
    }
    return __cjwasm_is_digit(s)
}
func __cjwasm_kind_of(s: String): TokenKind {
    if (s == "var") { return VAR }
    if (s == "let") { return LET }
    if (s == ":") { return COLON }
    if (s == "=") { return ASSIGN }
    if (s == "+") { return ADD }
    if (s == "-") { return SUB }
    if (s == "*") { return MUL }
    if (s == "/") { return DIV }
    if (s == "%") { return MOD }
    if (s == ".") { return DOT }
    if (s == ",") { return COMMA }
    if (s == ";") { return SEMI }
    if (s == "(") { return LPAREN }
    if (s == ")") { return RPAREN }
    if (s == "[") { return LSQUARE }
    if (s == "]") { return RSQUARE }
    if (s == "@") { return AT }
    if (s == "$") { return DOLLAR }
    if (s == "?") { return QUEST }
    if (s == "Int64") { return INT64 }
    if (s == "Int32") { return INT32 }
    if (s == "Int16") { return INT16 }
    if (s == "Int8") { return INT8 }
    if (s == "Float64") { return FLOAT64 }
    if (s.size == 0) { return OTHER }
    if (__cjwasm_is_number(s)) { return INTEGER_LITERAL }
    if (__cjwasm_is_letter(s)) { return IDENTIFIER }
    return OTHER
}
func __cjwasm_kind_text(k: TokenKind): String {
    if (k == VAR) { return "var" }
    if (k == LET) { return "let" }
    if (k == COLON) { return ":" }
    if (k == ASSIGN) { return "=" }
    if (k == ADD) { return "+" }
    if (k == SUB) { return "-" }
    if (k == MUL) { return "*" }
    if (k == DIV) { return "/" }
    if (k == MOD) { return "%" }
    if (k == DOT) { return "." }
    if (k == COMMA) { return "," }
    if (k == SEMI) { return ";" }
    if (k == LPAREN) { return "(" }
    if (k == RPAREN) { return ")" }
    if (k == LSQUARE) { return "[" }
    if (k == RSQUARE) { return "]" }
    if (k == AT) { return "@" }
    if (k == DOLLAR) { return "$" }
    if (k == QUEST) { return "?" }
    if (k == INT64) { return "Int64" }
    if (k == INT32) { return "Int32" }
    if (k == INT16) { return "Int16" }
    if (k == INT8) { return "Int8" }
    if (k == FLOAT64) { return "Float64" }
    return ""
}
func __cjwasm_l_tight(k: TokenKind): Bool {
    return k == DOT || k == LPAREN || k == LSQUARE || k == AT || k == DOLLAR || k == QUEST
}
func __cjwasm_r_tight(k: TokenKind): Bool {
    return k == DOT || k == COMMA || k == COLON || k == SEMI || k == LPAREN || k == RPAREN || k == LSQUARE || k == RSQUARE || k == QUEST
}

open class Tokens {
    public var text: String
    public var size: Int64
    public var toks: Array<String>
    public init(t: String, n: Int64, ts: Array<String>) { this.text = t; this.size = n; this.toks = ts }
    public init() { this.text = ""; this.size = 0; this.toks = Array<String>(0, repeat: "") }
    public func toString(): String { return this.text }
    public func toTokens(): Tokens { return this }
    public func tokenAt(i: Int64): Tokens {
        let s = this.toks[i]
        return Tokens(s, 1, [s])
    }
    operator func +(rhs: Tokens): Tokens {
        if (this.size == 0) { return rhs }
        if (rhs.size == 0) { return this }
        let lk = __cjwasm_kind_of(this.toks[this.size - 1])
        let rk = __cjwasm_kind_of(rhs.toks[0])
        var sep = " "
        if (__cjwasm_l_tight(lk) || __cjwasm_r_tight(rk)) { sep = "" }
        return Tokens(this.text + sep + rhs.text, this.size + rhs.size, __cjwasm_concat(this.toks, rhs.toks))
    }
}

class Token <: Tokens {
    public var kind: TokenKind
    public init(k: TokenKind, t: String) { super(t, 1, [t]); this.kind = k }
    public init(k: TokenKind) { super(__cjwasm_kind_text(k), 1, [__cjwasm_kind_text(k)]); this.kind = k }
}

open class Node {
    public var toks: Tokens
    public init() { this.toks = Tokens() }
    public init(t: Tokens) { this.toks = t }
    public open func toTokens(): Tokens { return this.toks }
}

open class Type <: Node {
    public init() { super() }
    public init(t: Tokens) { super(t) }
}
class PrimitiveType <: Type {
    public var keyword: Token
    public init(k: Token) { super(k.toTokens()); this.keyword = k }
}
open class Expr <: Node {
    public init() { super() }
    public init(t: Tokens) { super(t) }
}
class LitConstExpr <: Expr {
    public var literal: Token
    public init(k: Token, t: Tokens) { super(t); this.literal = k }
}
class BinaryExpr <: Expr {
    public var leftExpr: Expr
    public var op: Token
    public var rightExpr: Expr
    public init(l: Expr, o: Token, r: Expr, t: Tokens) { super(t); this.leftExpr = l; this.op = o; this.rightExpr = r }
}
class VarDecl <: Node {
    public var identifier: Token
    public var declType: Type
    public var expr: Expr
    public init(id: Token, dt: Type, e: Expr) { super(); this.identifier = id; this.declType = dt; this.expr = e }
    public func traverse(v: Visitor): Unit { v.visit(this) }
}
open class Visitor {
    public open func visit(v: VarDecl): Unit { }
}

func __cjwasm_join_span(a: Array<String>, lo: Int64, hi: Int64): String {
    var r = ""
    var k = lo
    while (k < hi) {
        if (k > lo) { r = r + " " }
        r = r + a[k]
        k = k + 1
    }
    return r
}
func __cjwasm_span_arr(a: Array<String>, lo: Int64, hi: Int64): Array<String> {
    var r = Array<String>(hi - lo, repeat: "")
    var k = lo
    while (k < hi) { r[k - lo] = a[k]; k = k + 1 }
    return r
}
func __cjwasm_parse_expr_from(a: Array<String>, lo: Int64, hi: Int64): Expr {
    var depth = 0
    var split = -1
    var k = lo
    while (k < hi) {
        let s = a[k]
        if (s == "(" || s == "[" || s == "{") { depth = depth + 1 }
        else if (s == ")" || s == "]" || s == "}") { depth = depth - 1 }
        else if (depth == 0 && (s == "+" || s == "-")) { split = k }
        k = k + 1
    }
    if (split < 0) {
        depth = 0
        k = lo
        while (k < hi) {
            let s = a[k]
            if (s == "(" || s == "[" || s == "{") { depth = depth + 1 }
            else if (s == ")" || s == "]" || s == "}") { depth = depth - 1 }
            else if (depth == 0 && (s == "*" || s == "/" || s == "%")) { split = k }
            k = k + 1
        }
    }
    let txt = __cjwasm_join_span(a, lo, hi)
    if (split >= 0) {
        let l = __cjwasm_parse_expr_from(a, lo, split)
        let r = __cjwasm_parse_expr_from(a, split + 1, hi)
        let opText = a[split]
        return BinaryExpr(l, Token(__cjwasm_kind_of(opText), opText), r, Tokens(txt, hi - lo, __cjwasm_span_arr(a, lo, hi)))
    }
    var kind = OTHER
    if (hi - lo == 1) { kind = __cjwasm_kind_of(a[lo]) }
    return LitConstExpr(Token(kind, txt), Tokens(txt, hi - lo, __cjwasm_span_arr(a, lo, hi)))
}
func parseExpr(code: Tokens): Expr {
    let n = code.size
    if (n == 0) { return Expr() }
    return __cjwasm_parse_expr_from(code.toks, 0, n)
}
func parseDecl(code: Tokens): VarDecl {
    let n = code.size
    let a = code.toks
    var i = 0
    if (i < n && (a[i] == "var" || a[i] == "let")) { i = i + 1 }
    var idText = ""
    if (i < n) { idText = a[i]; i = i + 1 }
    let idTok = Token(IDENTIFIER, idText)
    var dt: Type = Type()
    if (i < n && a[i] == ":") {
        i = i + 1
        if (i < n) {
            let tyText = a[i]
            dt = PrimitiveType(Token(__cjwasm_kind_of(tyText), tyText))
            i = i + 1
        }
    }
    var ex: Expr = Expr()
    if (i < n && a[i] == "=") {
        i = i + 1
        ex = __cjwasm_parse_expr_from(a, i, n)
    }
    return VarDecl(idTok, dt, ex)
}

func __cjwasm_token_of(s: String): Tokens { return Tokens(s, 1, [s]) }
func __cjwasm_tok_ident(v: Tokens): Tokens { return v }
func __cjwasm_str_to_tokens(v: String): Tokens { let s = "\"" + v + "\""; return Tokens(s, 1, [s]) }
func __cjwasm_to_tokens(v: Tokens): Tokens { return v }
func __cjwasm_to_tokens(v: Int64): Tokens { let s = v.toString(); return Tokens(s, 1, [s]) }
func __cjwasm_to_tokens(v: Bool): Tokens { let s = v.toString(); return Tokens(s, 1, [s]) }
func __cjwasm_to_tokens(v: Float64): Tokens { let s = v.toString(); return Tokens(s, 1, [s]) }
func __cjwasm_to_tokens(v: String): Tokens { let s = "\"" + v + "\""; return Tokens(s, 1, [s]) }
"#;

/// w194a：一次宏体执行翻译的上下文（生成被调宏函数、去重、防递归）。
struct EvalTranslator<'a> {
    defs: &'a MacroDefs,
    fns: Vec<String>,
    /// (file_id, name, param_count) -> 生成的函数名
    emitted: Vec<(usize, String, usize, String)>,
    /// 正在翻译的宏（自递归/互递归检测）。
    stack: Vec<(usize, String, usize)>,
    /// w196a：已内联的普通包函数（按 `包名|函数名|形参原文` 去重）。
    user_fns: Vec<String>,
    /// 生成函数名的单调计数（避免父子函数重名）。
    next_id: usize,
    /// w197a：本次宏调用所处的展开栈（外层宏名，由外到内）。用于把
    /// `insideParentContext("X")` 折叠为常量、并校验 `assertParentContext("X")`。
    ancestry: Vec<String>,
    /// w197a：展开期违规（如 assertParentContext 失败）的错误信息。
    err: Option<String>,
}

impl<'a> EvalTranslator<'a> {
    fn new(defs: &'a MacroDefs, ancestry: &[String]) -> Self {
        EvalTranslator {
            defs,
            fns: Vec::new(),
            emitted: Vec::new(),
            stack: Vec::new(),
            user_fns: Vec::new(),
            next_id: 0,
            ancestry: ancestry.to_vec(),
            err: None,
        }
    }

    fn key(def: &MacroDef) -> (usize, String, usize) {
        (def.file_id, def.name.clone(), def.params.len())
    }

    /// 为 `def` 生成（或复用）一个执行函数，返回函数名。
    fn ensure_fn(&mut self, def: &MacroDef) -> Option<String> {
        let key = Self::key(def);
        if let Some((_, _, _, name)) = self.emitted.iter().find(|e| e.0 == key.0 && e.1 == key.1 && e.2 == key.2) {
            return Some(name.clone());
        }
        if self.stack.contains(&key) {
            return None; // 自递归/互递归：不展开
        }
        let fname = format!("__cjwasm_macro_{}", self.next_id);
        self.next_id += 1;
        self.stack.push(key);
        let body_src = self.translate_body(def);
        self.stack.pop();
        let body_src = body_src?;
        let params = def
            .params
            .iter()
            .map(|p| format!("{}: Tokens", p))
            .collect::<Vec<_>>()
            .join(", ");
        self.fns.push(format!(
            "func {}({}): Tokens {{\n{}\n}}",
            fname, params, body_src
        ));
        self.emitted.push((
            def.file_id,
            def.name.clone(),
            def.params.len(),
            fname.clone(),
        ));
        Some(fname)
    }

    /// 翻译宏体为一个 Cangjie 函数体（含显式 `return` 或语句块）。
    fn translate_body(&mut self, def: &MacroDef) -> Option<String> {
        let rewritten = self.rewrite(def, &def.raw_body)?;
        let trimmed = rewritten.trim();
        if trimmed.is_empty() {
            return Some(format!("    return {};", tokens_literal("")));
        }
        // 单个尾随分号不改变表达式性质。
        let expr = trimmed.strip_suffix(';').map(str::trim_end).unwrap_or(trimmed);
        // w198a：用编译器自身的表达式解析器判定「整段是否恰为一个表达式」。
        // 此前仅看首个关键字/顶层分号，`print(...)\nlet x = ...` 这类以调用
        // 开头、随后是多条语句的宏体会被误当作表达式包进 `return (...)` 而
        // 生成非法程序（语法树接口的宏体即此形态）。
        if is_single_expression(expr) {
            Some(format!("    return ({});", expr))
        } else {
            Some(format!("    {}", trimmed))
        }
    }

    /// 改写一段源码中的 `quote(...)` / `@Macro(...)` / `Token(...)` / `Tokens()`。
    fn rewrite(&mut self, def: &MacroDef, text: &str) -> Option<String> {
        let toks: Vec<(usize, Token, usize)> = crate::lexer::Lexer::new(text)
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        let mut out = String::with_capacity(text.len());
        let mut cursor = 0usize;
        let mut i = 0usize;
        while i < toks.len() {
            let (s, tok, e) = &toks[i];
            out.push_str(text.get(cursor..*s)?);
            match tok {
                Token::Quote => {
                    if !matches!(toks.get(i + 1).map(|t| &t.1), Some(Token::LParen)) {
                        return None;
                    }
                    let close = match_close(&toks, i + 1)?;
                    let content = text.get(toks[i + 1].2..toks[close].0)?;
                    out.push_str(&self.quote_expr(def, content)?);
                    cursor = toks[close].2;
                    i = close + 1;
                }
                Token::At => {
                    let name_tok = toks.get(i + 1)?;
                    let name = ident_text(text, name_tok)?.to_string();
                    if !matches!(toks.get(i + 2).map(|t| &t.1), Some(Token::LParen)) {
                        return None;
                    }
                    let close = match_close(&toks, i + 2)?;
                    let inner = text.get(toks[i + 2].2..toks[close].0)?;
                    let raw_args = split_top_level_args(inner);
                    let mut args = Vec::with_capacity(raw_args.len());
                    for a in &raw_args {
                        args.push(self.rewrite(def, a)?);
                    }
                    let cand = self.defs.get(&name)?.iter().find(|d| {
                        nested_def_visible(d, def) && d.params.len() == args.len()
                    })?;
                    let fname = self.ensure_fn(cand)?;
                    out.push_str(&format!("{}({})", fname, args.join(", ")));
                    cursor = toks[close].2;
                    i = close + 1;
                }
                _ => {
                    // `Token(...)` / `Tokens()` 构造。
                    let word = ident_text(text, &toks[i]);
                    // w197a：父上下文查询/断言折叠。
                    // - `insideParentContext("X")` → 该调用是否处于 X 的展开之中；
                    // - `assertParentContext("X")` → 不成立时编译错误（上方
                    //   resolve 已按 raw_body 预检；此处只需在成立时折叠为空）。
                    if let Some(w) = word {
                        if (w == "insideParentContext" || w == "assertParentContext")
                            && matches!(toks.get(i + 1).map(|t| &t.1), Some(Token::LParen))
                        {
                            let close = match_close(&toks, i + 1)?;
                            let inner = text.get(toks[i + 1].2..toks[close].0)?;
                            let ctx = literal_string_value(inner)?;
                            let inside = self.ancestry.iter().any(|n| n == &ctx);
                            if w == "insideParentContext" {
                                out.push_str(if inside { "true" } else { "false" });
                            } else if !inside {
                                // 预检应已拦截；此处作为兜底。
                                self.err = Some(format!(
                                    "宏调用不处于 '{}' 的展开之中（assertParentContext，14.2.4(5)）",
                                    ctx
                                ));
                                return None;
                            } else {
                                // 断言成立：整条语句折叠为空（吞掉紧随的 `;`，
                                // 使后续语句/表达式保持合法）。
                                cursor = toks[close].2;
                                i = close + 1;
                                if matches!(toks.get(i).map(|t| &t.1), Some(Token::Semicolon)) {
                                    cursor = toks[i].2;
                                    i += 1;
                                }
                                continue;
                            }
                            cursor = toks[close].2;
                            i = close + 1;
                            continue;
                        }
                    }
                    if let (Some(w), Some(Token::LParen)) =
                        (word, toks.get(i + 1).map(|t| &t.1))
                    {
                        if w == "Token" || w == "Tokens" {
                            let close = match_close(&toks, i + 1)?;
                            let inner = text.get(toks[i + 1].2..toks[close].0)?;
                            out.push_str(&self.token_expr(def, w, inner)?);
                            cursor = toks[close].2;
                            i = close + 1;
                            continue;
                        }
                    }
                    // w196a：宏形参（`Tokens` 值）按下标取词法单元：
                    // `x[i]` → `x.tokenAt(i)`；可带 `.toTokens()` 后缀。
                    if let Some(w) = word {
                        if def.params.iter().any(|p| p == w)
                            && matches!(toks.get(i + 1).map(|t| &t.1), Some(Token::LBracket))
                        {
                            let close = match_close(&toks, i + 1)?;
                            let inner = text.get(toks[i + 1].2..toks[close].0)?;
                            let idx = self.rewrite(def, inner)?;
                            let mut next = close + 1;
                            // 可选 `.toTokens()`（其值就是该 token 的 Tokens）。
                            if matches!(toks.get(next).map(|t| &t.1), Some(Token::Dot))
                                && toks
                                    .get(next + 1)
                                    .and_then(|t| ident_text(text, t))
                                    .is_some_and(|n| n == "toTokens")
                                && matches!(
                                    toks.get(next + 2).map(|t| &t.1),
                                    Some(Token::LParen)
                                )
                                && matches!(
                                    toks.get(next + 3).map(|t| &t.1),
                                    Some(Token::RParen)
                                )
                            {
                                next += 4;
                            }
                            out.push_str(&format!("{}.tokenAt({})", w, idx));
                            cursor = toks[next - 1].2;
                            i = next;
                            continue;
                        }
                        // w196a：宏体内调用所导入普通包的普通函数——把该函数
                        // 一并编入生成程序（仅当定义点可见）。
                        let is_call = matches!(toks.get(i + 1).map(|t| &t.1), Some(Token::LParen))
                            && !(i > 0 && matches!(&toks[i - 1].1, Token::Dot));
                        if is_call {
                            if let Some(f) = self.find_plain_fn(w, def) {
                                let f = f.clone();
                                self.ensure_user_fn(&f)?;
                            }
                        }
                    }
                    out.push_str(text.get(*s..*e)?);
                    cursor = *e;
                    i += 1;
                }
            }
        }
        out.push_str(text.get(cursor..)?);
        Some(out)
    }

    /// `Token(kind)` / `Token(kind, text)` / `Tokens()` → 常量 Tokens 表达式。
    fn token_expr(&mut self, def: &MacroDef, word: &str, inner: &str) -> Option<String> {
        let args = split_top_level_args(inner);
        if word == "Tokens" {
            if args.is_empty() {
                return Some(tokens_literal(""));
            }
            return None;
        }
        match args.len() {
            1 => {
                let kind = args[0].trim().trim_start_matches("TokenKind.").trim();
                let text = crate::macro_runtime::token_kind_default_text(kind)?;
                Some(tokens_literal(text))
            }
            2 => {
                // 第二实参是词法单元文本表达式（字面量或运行期字符串）——单个
                // token，运行时构造以避免重复求值。
                let text_expr = self.rewrite(def, &args[1])?;
                Some(format!("__cjwasm_token_of({})", text_expr))
            }
            _ => None,
        }
    }

    /// w196a：宏定义点可见的普通包函数（按包名 + `public` 可见性）。
    fn find_plain_fn(&self, name: &str, def: &MacroDef) -> Option<&'a PlainFunc> {
        self.defs.plain_funcs.iter().find(|f| {
            f.name == name
                && (f.package == def.package
                    || (f.is_public && def.imports.iter().any(|p| p == &f.package)))
        })
    }

    /// w196a：把普通包函数原文并入生成程序（同签名只并入一次）。
    fn ensure_user_fn(&mut self, f: &PlainFunc) -> Option<String> {
        let key = format!("{}|{}|{}", f.package, f.name, f.params);
        if self.user_fns.contains(&key) {
            return Some(f.name.clone());
        }
        self.user_fns.push(key);
        let ret = if f.ret.is_empty() {
            String::new()
        } else {
            format!(": {}", f.ret)
        };
        self.fns
            .push(format!("func {}({}){} {{\n{}\n}}", f.name, f.params, ret, f.body));
        Some(f.name.clone())
    }

    /// `quote(内容)` → 由常量片段、形参与复杂 `$(expr)` 插值拼接成的 Tokens 表达式。
    /// w196a：支持 `$(expr)`（含 `x[i].toTokens()`、普通函数调用等编译期表达式）。
    fn quote_expr(&mut self, def: &MacroDef, content: &str) -> Option<String> {
        let toks: Vec<(usize, Token, usize)> = crate::lexer::Lexer::new(content)
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        let mut parts: Vec<String> = Vec::new();
        let mut pending = String::new();
        let mut cursor = 0usize;
        let mut i = 0usize;
        while i < toks.len() {
            let (s, tok, e) = &toks[i];
            match tok {
                Token::Dollar => {
                    let next = toks.get(i + 1)?;
                    // `$param`
                    if let Some(txt) = ident_text(content, next) {
                        if let Some(idx) = def.params.iter().position(|p| p == txt) {
                            pending.push_str(content.get(cursor..*s)?);
                            self.flush_literal(&mut pending, &mut parts);
                            parts.push(def.params.get(idx)?.clone());
                            cursor = next.2;
                            i += 2;
                            continue;
                        }
                        // w198a：`$局部变量`（非形参）——官方语义允许插值宏体内
                        // 任何 Tokens 值（如 `let lhs = p.leftExpr.toTokens();
                        // quote(@rec($lhs) + ...)`）。裸 `$ident` 按 Tokens 处理。
                        pending.push_str(content.get(cursor..*s)?);
                        self.flush_literal(&mut pending, &mut parts);
                        parts.push(format!("__cjwasm_tok_ident({})", txt));
                        cursor = next.2;
                        i += 2;
                        continue;
                    }
                    // `$(param)` / `$(expr)`
                    if matches!(next.1, Token::LParen) {
                        let close = match_close(&toks, i + 1)?;
                        let inner = content.get(toks[i + 1].2..toks[close].0)?.trim();
                        pending.push_str(content.get(cursor..*s)?);
                        self.flush_literal(&mut pending, &mut parts);
                        if is_ident_text(inner) {
                            if let Some(idx) = def.params.iter().position(|p| p == inner) {
                                parts.push(def.params.get(idx)?.clone());
                                cursor = toks[close].2;
                                i = close + 1;
                                continue;
                            }
                        }
                        let rewritten = self.rewrite(def, inner)?;
                        // w198a：语法上已确定产生 Tokens 的插值（`.toTokens()` /
                        // `Tokens(...)` / 嵌套 `quote(...)`）直接用非重载的恒等
                        // 转换——链式方法调用的静态类型在重载消解处可能退化为
                        // Unknown，从而误选 String 重载（实测会把结果当指针打印）。
                        let t = inner.trim();
                        let known_tokens = t.ends_with(".toTokens()")
                            || t.starts_with("Tokens(")
                            || t.starts_with("quote(");
                        if known_tokens {
                            parts.push(format!("__cjwasm_tok_ident({})", rewritten));
                        } else if t.ends_with(".toString()") {
                            // 字符串值插值（`$(x.toString())`）：单一签名的
                            // String 转换，不经过重载消解（链式调用的静态类型
                            // 在重载处可能 Unknown，误选其它重载）。
                            parts.push(format!("__cjwasm_str_to_tokens({})", rewritten));
                        } else {
                            parts.push(format!("__cjwasm_to_tokens({})", rewritten));
                        }
                        cursor = toks[close].2;
                        i = close + 1;
                        continue;
                    }
                    return None;
                }
                Token::Backslash => {
                    let (s2, _, e2) = toks.get(i + 1)?;
                    pending.push_str(content.get(cursor..*s)?);
                    pending.push_str(content.get(*s2..*e2)?);
                    cursor = *e2;
                    i += 2;
                }
                _ => {
                    pending.push_str(content.get(cursor..*s)?);
                    pending.push_str(content.get(*s..*e)?);
                    cursor = *e;
                    i += 1;
                }
            }
        }
        pending.push_str(content.get(cursor..)?);
        self.flush_literal(&mut pending, &mut parts);
        if parts.is_empty() {
            Some(tokens_literal(""))
        } else if parts.len() == 1 && parts[0].starts_with("__cjwasm_to_tokens(") {
            // 单个非 Tokens 值插值（如 `quote($(2 + 3))`）若作为宏函数返回值，
            // 展开成「裸的重载函数调用」会让返回值判型落到用户类 `Tokens` 与
            // w195a 伪 Tokens 的不同 Ty 表示上，触发「函数声明返回 Tokens，实际
            // 返回 Tokens」的误报（生成程序编译失败）。补一项空 Tokens 使其成为
            // `+` 运算（语义不变：`x + 空` 仍为 x）。
            Some(format!(
                "({} + {})",
                parts[0],
                tokens_literal("")
            ))
        } else {
            Some(format!("({})", parts.join(" + ")))
        }
    }

    /// 把累积的字面片段转成常量 `Tokens(...)` 项。
    fn flush_literal(&self, pending: &mut String, parts: &mut Vec<String>) {
        if !pending.trim().is_empty() {
            parts.push(tokens_literal(pending));
        }
        pending.clear();
    }
}

/// w196a：把一段词法单元文本渲染成生成程序中的 `Tokens(text, n, [tok...])` 常量。
fn tokens_literal(text: &str) -> String {
    let toks = crate::macro_runtime::Tokens::parse(text);
    let n = toks.as_ref().map(|t| t.tokens.len()).unwrap_or(0);
    let texts: Vec<String> = toks
        .map(|t| t.tokens.into_iter().map(|tk| tk.text).collect())
        .unwrap_or_default();
    let arr = if texts.is_empty() {
        "Array<String>(0, repeat: \"\")".to_string()
    } else {
        format!(
            "[{}]",
            texts
                .iter()
                .map(|t| crate::macro_runtime::cj_string_literal(t))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    format!(
        "Tokens({}, {}, {})",
        crate::macro_runtime::cj_string_literal(text),
        n,
        arr
    )
}

/// w198a：`t` 是否恰为一个完整的表达式（用编译器自身的表达式解析器判定，
/// 且必须消费全部词法单元）。用于区分「表达式体」与「语句序列体」。
fn is_single_expression(t: &str) -> bool {
    let Ok(toks) = crate::lexer::Lexer::new(t).collect::<Result<Vec<_>, _>>() else {
        return false;
    };
    let n = toks.len();
    if n == 0 {
        return false;
    }
    let mut p = crate::parser::Parser::new(toks);
    if p.parse_expr().is_err() {
        return false;
    }
    p.pos >= n && p.pushback.is_none()
}

/// w194a：把 `def` 的宏体与实参翻译成可执行程序，返回宿主可运行的程序源码。
/// w197a：返回 `Err` 表示展开期硬违规（如 assertParentContext 失败）；`Ok(None)`
/// 仍表示翻译失败、按原行为回退为「不展开」。
fn build_macro_eval_program(
    defs: &MacroDefs,
    def: &MacroDef,
    args: &[String],
    ancestry: &[String],
) -> Result<Option<String>, String> {
    let mut tr = EvalTranslator::new(defs, ancestry);
    let target = match tr.ensure_fn(def) {
        Some(t) => t,
        None => return match tr.err {
            Some(e) => Err(e),
            None => Ok(None),
        },
    };
    let mut call_args = Vec::with_capacity(args.len());
    for a in args {
        call_args.push(tokens_literal(a));
    }
    // w198a：把生成程序引用到的宏包顶层类定义并入（如访问者子类）。
    let fns_joined = tr.fns.join("\n\n");
    let class_srcs = select_eval_classes(&defs.classes, &fns_joined);
    let classes_joined = class_srcs.join("\n\n");
    Ok(Some(format!(
        "{}\n\n{}\n\n{}\n\nmain() {{\n    let r = {}({})\n    let s = r.text\n    println(s.size.toString())\n    print(s)\n}}\n",
        EVAL_PRELUDE,
        classes_joined,
        fns_joined,
        target,
        call_args.join(", ")
    )))
}

/// w198a：从宏包顶层类中选出生成程序实际引用到的类（含传递引用）。
///
/// 与前置部分同名的节点类（`Tokens`/`Visitor`/…）一律跳过，保证使用前置部分
/// 的统一定义；只并入宏体翻译结果中出现过类名的声明，避免无关类（可能含
/// 不支持的语法）拖垮整个生成程序。
fn select_eval_classes(classes: &[(String, String)], fns: &str) -> Vec<String> {
    const RESERVED: &[&str] = &[
        "Tokens", "Token", "Node", "Type", "PrimitiveType", "Expr", "LitConstExpr",
        "BinaryExpr", "VarDecl", "Visitor",
    ];
    let mut chosen: Vec<usize> = Vec::new();
    let mut text = fns.to_string();
    loop {
        let mut progress = false;
        for (i, (name, src)) in classes.iter().enumerate() {
            if chosen.contains(&i) || RESERVED.contains(&name.as_str()) {
                continue;
            }
            if ident_mentioned(&text, name) {
                chosen.push(i);
                text.push('\n');
                text.push_str(src);
                progress = true;
            }
        }
        if !progress {
            break;
        }
    }
    chosen.sort_unstable();
    chosen.into_iter().map(|i| classes[i].1.clone()).collect()
}

/// `text` 中是否以完整标识符形式出现 `name`（避免子串误命中）。
fn ident_mentioned(text: &str, name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    let bytes = text.as_bytes();
    let is_ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut i = 0usize;
    while let Some(p) = text[i..].find(name) {
        let a = i + p;
        let e = a + name.len();
        let left_ok = a == 0 || !is_ident(bytes[a - 1]);
        let right_ok = e >= bytes.len() || !is_ident(bytes[e]);
        if left_ok && right_ok {
            return true;
        }
        i = e;
    }
    false
}

/// w194a（阶段 B2a）：经「编译为 wasm + 宿主执行」求值一个含逻辑的宏体。
///
/// 仅当执行路径可用时执行；翻译失败、编译失败、运行失败或结果词法校验失败
/// 都返回 `None`，调用方保持原有「不展开」行为。
fn eval_macro_def_via_wasm(
    def: &MacroDef,
    args: &[String],
    defs: &MacroDefs,
    ancestry: &[String],
) -> Result<Option<String>, String> {
    if !crate::macro_runtime::enabled() {
        // 默认路径：首次遇到不可静态展开的宏体时惰性探测 wasmtime。库调用者
        // 未允许自动模式时这里直接返回 false，行为与改动前一致。
        if !crate::macro_runtime::enable_auto() {
            return Ok(None);
        }
    }
    if !crate::macro_runtime::enabled() {
        return Ok(None);
    }
    let program = match build_macro_eval_program(defs, def, args, ancestry)? {
        Some(p) => p,
        None => return Ok(None),
    };
    let Some(out) = crate::macro_runtime::run_program(&program) else {
        return Ok(None);
    };
    // 结果重新词法后必须能得到同样的 token 序列，否则视为不可执行。
    if crate::macro_runtime::Tokens::parse(&out).is_none() {
        return Ok(None);
    }
    Ok(Some(out))
}

/// w192a：对一份宏体（在 `def` 的形参作用域内、以 `args` 为形参取值）求展开文本。
/// `NestedCall` 先递归展开内层宏，再把其展开文本重新当作 `def` 的宏体求值——
/// 对应官方「内层宏展开 tokens 并入外层宏体后执行」的语义。
fn resolve_macro_body(
    body: &MacroBody,
    def: &MacroDef,
    args: &[String],
    defs: &MacroDefs,
    depth: usize,
    ancestry: &[String],
) -> Result<Option<String>, String> {
    // w197a：assertParentContext("X") 预检——把该调用视为硬性约束：当前展开不在
    // X 的展开结果之中时直接编译失败（14.2.4(5)）。扫描宏体（quote 之外），
    // 因此 `quote(...)` 内的同名文本只是模板 token，不参与判定。
    for ctx in macro_body_assert_parent_contexts(&def.raw_body) {
        if !ancestry.iter().any(|n| n == &ctx) {
            return Err(format!(
                "The macro call '{}' should with the surround code contains a call '{}'",
                def.name, ctx
            ));
        }
    }
    match body {
        MacroBody::Template(items) => {
            if let Some(out) = eval_template_via_wasm(items, args) {
                return Ok(Some(out));
            }
            let mut s = String::new();
            for it in items {
                match it {
                    MacroTplItem::Lit { gap, text } => {
                        s.push_str(gap);
                        s.push_str(text);
                    }
                    MacroTplItem::Param { gap, index } => {
                        let Some(a) = args.get(*index) else {
                            return Ok(None);
                        };
                        s.push_str(gap);
                        s.push_str(a);
                    }
                }
            }
            Ok(Some(s))
        }
        MacroBody::PassThrough(idx) => Ok(args.get(*idx).cloned()),
        MacroBody::Empty => Ok(Some(String::new())),
        MacroBody::Eval => {
            // w194a（阶段 B2a）：文本展开无法处理的宏体交给编译期执行。
            if depth >= MAX_NESTED_MACRO_DEPTH {
                return Ok(None);
            }
            eval_macro_def_via_wasm(def, args, defs, ancestry)
        }
        MacroBody::NestedCall { name, args: arg_tmpls } => {
            if depth >= MAX_NESTED_MACRO_DEPTH {
                return Ok(None);
            }
            let mut nargs = Vec::with_capacity(arg_tmpls.len());
            for tmpl in arg_tmpls {
                let Some(v) = render_body_arg(tmpl, &def.params, args) else {
                    return Ok(None);
                };
                nargs.push(v);
            }
            let Some(cand) = defs.get(name).and_then(|v| {
                v.iter()
                    .find(|d| nested_def_visible(d, def) && d.params.len() == nargs.len())
            }) else {
                return Ok(None);
            };
            // w197a：quote 之外的宏递归（直接或间接）不允许（14.2.4(11)(16)）：
            // `NestedCall` 是「宏体恰为一条顶层 @Other 调用」，若目标宏已出现在
            // 当前展开栈中（含自身），即为递归调用。
            if cand.name == def.name || ancestry.iter().any(|n| n == &cand.name) {
                return Err(format!(
                    "macro cannot invoke itself as a macro, directly or indirectly（14.2.4(11)）：'{}' -> @{}",
                    def.name, cand.name
                ));
            }
            // w197a：内层宏执行时处于本宏的展开之中——父上下文栈追加本宏名。
            let mut child_ancestry = ancestry.to_vec();
            child_ancestry.push(def.name.clone());
            let Some(nested_out) =
                resolve_macro_body(&cand.body, cand, &nargs, defs, depth + 1, &child_ancestry)?
            else {
                return Ok(None);
            };
            // 内层展开文本并入本宏体后继续求值；若无法规约为宏体形态，则它就是
            // 本宏体的取值（无显式返回类型的宏直接透传其 token 序列，如 05 a02）。
            match analyze_macro_body(&nested_out, &def.params) {
                Some(next) => resolve_macro_body(&next, def, args, defs, depth + 1, ancestry),
                None => Ok(Some(nested_out)),
            }
        }
    }
}

/// 尝试在 tokens[i]（必须为 `@`）处展开宏调用。
/// w197a：返回 `(展开文本, 结束 token, 宏名)`；`ancestry` 为当前调用所处的
/// 外层宏展开栈；`err` 记录展开期硬违规（assertParentContext 失败）。
fn try_expand_at(
    tokens: &[(usize, Token, usize)],
    i: usize,
    src: &str,
    defs: &MacroDefs,
    file_id: usize,
    ancestry: &[String],
    err: &mut Option<String>,
) -> Option<(String, usize, String)> {
    let name = match tokens.get(i + 1) {
        Some(tok) => ident_text(src, tok)?.to_string(),
        None => return None,
    };
    let cands = defs.get(&name)?;
    if !cands.iter().any(|d| def_visible(d, &name, file_id, src)) {
        return None;
    }

    // 属性列表 `[...]`（可多组）与括号实参 `(...)`。
    let mut j = i + 2;
    let mut args: Vec<String> = Vec::new();
    while matches!(tokens.get(j).map(|t| &t.1), Some(Token::LBracket)) {
        let r = match_close(tokens, j)?;
        for (a, b) in split_groups(tokens, j + 1, r) {
            args.push(tokens_text(src, tokens, a, b));
        }
        j = r + 1;
    }
    let has_paren = matches!(tokens.get(j).map(|t| &t.1), Some(Token::LParen));
    if has_paren {
        let r = match_close(tokens, j)?;
        for (a, b) in split_groups(tokens, j + 1, r) {
            args.push(tokens_text(src, tokens, a, b));
        }
        j = r + 1;
    }

    // 选定重载：无括号形态的“输入声明”是宏的**最后一个**参数，因此优先选择
    // `params = 已给实参 + 1` 的重载（如 `@funcWrap[name] var a = 1` 命中
    // funcWrap(name, input)，而不是 funcWrap(input)）。有括号形态只能精确匹配。
    let mut chosen: Option<&MacroDef> = None;
    let mut expect_input = false;
    if !has_paren {
        for d in cands {
            if def_visible(d, &name, file_id, src) && d.params.len() == args.len() + 1 {
                chosen = Some(d);
                expect_input = true;
                break;
            }
        }
    }
    if chosen.is_none() {
        for d in cands {
            if def_visible(d, &name, file_id, src) && d.params.len() == args.len() {
                chosen = Some(d);
                break;
            }
        }
    }
    // w191a：`@M()` 括号内为空、而宏恰有一个输入参数时，视为传入空 token 序列
    //（14.1 a07_02：`public macro CompileTest3(input: Tokens)` 以 `@CompileTest3()`
    // 调用）。此前按精确实参数拒绝，导致 quote 结果保留为 Expr::Macro 而取值为 0。
    if chosen.is_none() && has_paren && args.is_empty() {
        for d in cands {
            if def_visible(d, &name, file_id, src) && d.params.len() == 1 {
                chosen = Some(d);
                args.push(String::new());
                break;
            }
        }
    }
    // w196a：宏只有一个 `Tokens` 形参、调用点给出多个实参时，全部实参按逗号
    // 合并成一个词法单元序列（cjc 实测：`@m(1, 2, 3, 4)` 的形参
    // `x.size == 7`、`x.toString() == "1, 2, 3, 4"`；14.2.5 a01）。
    if chosen.is_none() && has_paren && args.len() > 1 {
        if let Some(d) = cands
            .iter()
            .find(|d| def_visible(d, &name, file_id, src) && d.params.len() == 1)
        {
            let merged = args.join(", ");
            args = vec![merged];
            chosen = Some(d);
        }
    }
    let mut next = j;
    let def = if let Some(d) = chosen {
        if expect_input {
            let (next2, end_byte) = decl_input_end(tokens, j, src, defs)?;
            args.push(src[tokens[j].0..end_byte].to_string());
            next = next2;
        }
        d
    } else {
        return None;
    };
    if def.params.len() != args.len() {
        return None;
    }

    let out = match resolve_macro_body(&def.body, def, &args, defs, 0, ancestry) {
        Ok(Some(out)) => out,
        Ok(None) => return None,
        Err(e) => {
            *err = Some(e);
            return None;
        }
    };
    if !matches!(def.body, MacroBody::Empty) && !is_decl_expansion(&out) {
        // w184a：表达式位宏调用展开。此前仅声明位展开，`var r = @M(1)` /
        // `if (@compile(true))` 等表达式位调用保留为 Expr::Macro，语义层按
        // 未知表达式降级为 0（run_ok 失败的主因之一）。
        // 仅接受「单一表达式」产物：含顶层 `;` 的语句序列 / 块 / return 等
        // 语句形态保持不展开（语义层未覆盖，展开会引入伪错误——04 a11 的
        // @check 产物 `{ => … }(); f(…)` 被误报"返回类型不匹配"）。
        if !is_simple_expr_expansion(&out) {
            return None;
        }
    }
    // w192a（阶段 A2）：纯透传宏的输入是嵌套宏调用（`@Outer @Inner(...)`）时，
    // 展开产物即内层调用原文（`@Inner(...)`），下一轮先展开内层、其结果再作为
    // 外层输入——即官方「先内后外」（14.2.4(2)）。此前此处直接放弃展开。产物
    // 首 token 为 `@` 时仍需通过下文的嵌套宏可见性校验（14.2.5(3)）。
    // 模板把输入原样前置为嵌套宏（`quote(@Outer($x))` 之类产物的首 token 是 `@`）
    // 时，要求该嵌套宏在本文件可见（14.2.5(3)）；否则保持第一期拒收语义。
    if out.trim_start().starts_with('@') {
        let nested: String = out
            .trim_start()
            .trim_start_matches('@')
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        let visible = defs
            .get(&nested)
            .map(|v| v.iter().any(|d| def_visible(d, &nested, file_id, src)))
            .unwrap_or(false);
        if !visible {
            return None;
        }
    }
    Some((out, next, def.name.clone()))
}

/// 对已 strip 的源码做宏调用展开（文本替换 + 重词法，最多若干轮以支持嵌套宏）。
///
/// w197a：每轮记录「替换产物区间 → 外层宏展开栈（由外到内）」，下一轮展开该区间
/// 内的宏调用时即可得到正确的父上下文（`insideParentContext` /
/// `assertParentContext`），并在深度用尽后对**仍在递归展开**的残留调用报错
///（14.2.4(11)(13)：无终止条件的递归）。
pub fn expand_macro_invocations(
    source: &str,
    defs: &MacroDefs,
    file_id: usize,
) -> Result<String, String> {
    if defs.is_empty() || !source.contains('@') {
        return Ok(source.to_string());
    }
    let mut cur = source.to_string();
    // (start, end, ancestry)：当前源码中由宏展开产生的字节区间及其展开栈。
    let mut origins: Vec<(usize, usize, Vec<String>)> = Vec::new();
    for _ in 0..8 {
        let lexer = crate::lexer::Lexer::new(&cur);
        let tokens: Vec<(usize, Token, usize)> = match lexer.collect::<Result<Vec<_>, _>>() {
            Ok(t) => t,
            Err(_) => return Ok(cur),
        };
        // 调用点 byte 位置对应的展开栈（最内层）。
        let ancestry_at = |pos: usize| -> Vec<String> {
            origins
                .iter()
                .filter(|(a, b, _)| *a <= pos && pos < *b)
                .max_by_key(|(a, _, _)| *a)
                .map(|(_, _, c)| c.clone())
                .unwrap_or_default()
        };
        let mut repls: Vec<(usize, usize, String, Vec<String>)> = Vec::new();
        let mut expand_err: Option<String> = None;
        let mut i = 0usize;
        while i < tokens.len() {
            // `\@Name`：转义后的 `@` 是字面量 token，不是宏调用（14.2.2(19)
            // 生成代码不得含宏调用，由解析期同名实参检查拒收）。
            if matches!(&tokens[i].1, Token::At)
                && i > 0
                && matches!(&tokens[i - 1].1, Token::Backslash)
            {
                i += 1;
                continue;
            }
            if matches!(&tokens[i].1, Token::At) {
                // w184a：嵌套宏输入（`@Outer @Inner(x)`）中的内层 `@` 不是独立
                // 调用——其输入原文由外层宏的展开文本携带，在下一轮再展开。
                // 若在外层未展开时单独展开内层，会破坏外层调用形态（a02：
                // `@Outer @Inner(22+3)` 变成 `@Outer 22+3` → 解析错误）。
                if i >= 2
                    && matches!(&tokens[i - 1].1, Token::Ident(_))
                    && matches!(&tokens[i - 2].1, Token::At)
                {
                    i += 1;
                    continue;
                }
                let ancestry = ancestry_at(tokens[i].0);
                if let Some((text, next, def_name)) =
                    try_expand_at(&tokens, i, &cur, defs, file_id, &ancestry, &mut expand_err)
                {
                    if next > i && next <= tokens.len() {
                        let end = tokens[next - 1].2;
                        if tokens[i].0 < end {
                            let mut chain = ancestry;
                            chain.push(def_name);
                            repls.push((tokens[i].0, end, text, chain));
                            i = next;
                            continue;
                        }
                    }
                }
                if let Some(e) = expand_err.take() {
                    return Err(e);
                }
            }
            i += 1;
        }
        if repls.is_empty() {
            break;
        }
        // 在**旧坐标**下计算新区间位置：每个被替换区间之后的位置按累计 delta 平移。
        let shift_of = |pos: usize| -> usize {
            let mut d: isize = 0;
            for (s, e, t, _) in &repls {
                if *e <= pos {
                    d += t.len() as isize - (*e as isize - *s as isize);
                }
            }
            (pos as isize + d) as usize
        };
        let mut new_origins: Vec<(usize, usize, Vec<String>)> = Vec::new();
        for (a, b, chain) in origins.drain(..) {
            let overlapped = repls.iter().any(|(s, e, _, _)| a < *e && b > *s);
            if overlapped {
                continue;
            }
            new_origins.push((shift_of(a), shift_of(b), chain));
        }
        for (s, _e, t, chain) in &repls {
            let ns = shift_of(*s);
            new_origins.push((ns, ns + t.len(), chain.clone()));
        }
        origins = new_origins;
        for (s, e, t, _) in repls.into_iter().rev() {
            if s <= e && e <= cur.len() {
                cur.replace_range(s..e, &t);
            }
        }
    }
    // 深度用尽后：仍残留且处于**自身递归展开**中的宏调用 → 非终止递归，编译失败。
    if let Ok(tokens) = crate::lexer::Lexer::new(&cur).collect::<Result<Vec<_>, _>>() {
        let ancestry_at = |pos: usize| -> Vec<String> {
            origins
                .iter()
                .filter(|(a, b, _)| *a <= pos && pos < *b)
                .max_by_key(|(a, _, _)| *a)
                .map(|(_, _, c)| c.clone())
                .unwrap_or_default()
        };
        for i in 0..tokens.len() {
            if !matches!(&tokens[i].1, Token::At) {
                continue;
            }
            if i > 0 && matches!(&tokens[i - 1].1, Token::Backslash) {
                continue;
            }
            if i >= 2
                && matches!(&tokens[i - 1].1, Token::Ident(_))
                && matches!(&tokens[i - 2].1, Token::At)
            {
                continue;
            }
            let Some(name) = tokens.get(i + 1).and_then(|t| ident_text(&cur, t)) else {
                continue;
            };
            let visible = defs
                .get(name)
                .map(|v| v.iter().any(|d| def_visible(d, name, file_id, &cur)))
                .unwrap_or(false);
            if !visible {
                continue;
            }
            if ancestry_at(tokens[i].0).iter().any(|n| n == name) {
                return Err(format!(
                    "macro recursion requires a termination condition（14.2.4(13)）：@{}",
                    name
                ));
            }
        }
    }
    Ok(cur)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Token;
    use logos::Logos;

    fn tokenize(source: &str) -> Vec<(usize, Token, usize)> {
        Token::lexer(source)
            .spanned()
            .filter_map(|(tok, span)| tok.ok().map(|t| (span.start, t, span.end)))
            .collect()
    }

    #[test]
    fn test_expand_real_aux_file() {
        let aux = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/third_party/cangjie_test/Conformance/Compiler/testsuite/src/tests/06_class_and_interface/01_class/01_class_definition/04_class_body/a11/macro_defs.cj"
        ))
        .unwrap();
        let defs = collect_macro_defs(&[aux.as_str()]);
        assert!(!defs.is_empty());
        let src = "import ml.*\nclass Simple {\n  @MacroVar[macro_var](\"macro_var\")\n}\n";
        let out = expand_macro_invocations(src, &defs, 1).unwrap();
        assert!(out.contains("var macro_var"), "out={}", out);
    }

    #[test]
    fn test_expand_complex_param_interp() {
        // w191a：`$(param)` 括号插值——操作数为宏参数名时按实参 token 静态替换。
        let aux = "macro package ml\n\
                   import std.ast.*\n\
                   public macro Concat(first: Tokens, second: Tokens): Tokens {\n\
                     quote($(first) + $(second))\n\
                   }\n\
                   public macro Echo(input: Tokens): Tokens { quote($(input)) }\n";
        let defs = collect_macro_defs(&[aux]);
        assert!(!defs.is_empty(), "$(param) 宏应可静态分析");
        let src = "import ml.*\nmain() {\n  let s = @Concat[\"abc\"](\"def\")\n}\n";
        let out = expand_macro_invocations(src, &defs, 1).unwrap();
        assert!(out.contains("\"abc\" + \"def\""), "out={}", out);
        let src2 = "import ml.*\nmain() {\n  let s = @Echo(42)\n}\n";
        let out2 = expand_macro_invocations(src2, &defs, 1).unwrap();
        assert!(out2.contains("let s = 42"), "out2={}", out2);
        // 非参数名的复杂插值 `$(x + 1)` 仍不可静态展开。
        let aux2 = "macro package ml2\n\
                    import std.ast.*\n\
                    public macro C(x: Tokens): Tokens { quote($(x + 1)) }\n";
        let defs2 = collect_macro_defs(&[aux2]);
        let out3 = expand_macro_invocations("import ml2.*\nmain() { let s = @C(2) }\n", &defs2, 1).unwrap();
        assert!(out3.contains("@C(2)"), "复杂插值不应展开: out3={}", out3);

        // w191a：单输入参数宏以 `@Q()` 空括号调用 + quote 显式尾随分号。
        let aux3 = "macro package ml3\n\
                    import std.ast.*\n\
                    public macro Q(input: Tokens): Tokens { quote(\"a;b\";) }\n";
        let defs3 = collect_macro_defs(&[aux3]);
        let out4 = expand_macro_invocations("import ml3.*\nmain() { let s = @Q() }\n", &defs3, 1).unwrap();
        assert!(out4.contains("\"a;b\";"), "out4={}", out4);
    }

    #[test]
    fn test_expand_quote_binding_real_aux() {
        // w192a（阶段 A1）：`var mc = quote(...); quote($mc)` 绑定后使用，注释被跳过。
        let aux = "macro package ml\n\
                   import std.ast.*\n\
                   public macro CompileTest1(input: Tokens): Tokens {\n\
                     var mc = quote(/*multi-line\n            comment*/ 88)\n\
                     quote($mc)\n\
                   }\n\
                   public macro CompileTest2(input: Tokens): Tokens {\n\
                     var sc = quote(//single-line comment\n                  77)\n\
                     quote($sc)\n\
                   }\n";
        let defs = collect_macro_defs(&[aux]);
        assert!(!defs.is_empty(), "quote 绑定宏应可静态分析");
        let src = "import ml.*\nmain() {\n  var r1 = @CompileTest1()\n  var r2 = @CompileTest2()\n}\n";
        let out = expand_macro_invocations(src, &defs, 1).unwrap();
        assert!(out.contains("var r1 = 88"), "out={}", out);
        assert!(out.contains("var r2 = 77"), "out={}", out);
        assert!(!out.contains("@CompileTest"), "out={}", out);
        // 多 quote / 控制流仍不展开。
        let aux2 = "macro package ml2\nimport std.ast.*\n\
                    public macro Bad(x: Tokens): Tokens {\n\
                      var a = quote(1)\n\
                      if (a.size > 0) { var b = quote(2) }\n\
                      quote($a)\n\
                    }\n";
        let defs2 = collect_macro_defs(&[aux2]);
        let out2 = expand_macro_invocations("import ml2.*\nmain() { let v = @Bad(0) }\n", &defs2, 1).unwrap();
        assert!(out2.contains("@Bad(0)"), "含控制流不应展开: out2={}", out2);
    }

    #[test]
    fn test_expand_nested_call_body() {
        // w192a（阶段 A2②）：宏体恰为顶层 @Other(args) 时，内层先展开，结果并入
        // 外层宏体后按外层形参求值；跨包可见性按定义点 import 判定。
        let dep = "macro package dep\nimport std.ast.*\n\
                   public macro M1(x: Tokens) { x }\n";
        let main = "macro package outer\nimport std.ast.*\nimport dep.*\n\
                    public macro M(x: Tokens) { @M1(x) }\n";
        let defs = collect_macro_defs(&[dep, main]);
        assert!(!defs.is_empty(), "顶层 @Other 宏体应可静态分析");
        let src = "import outer.*\nmain() { let r = @M(176) }\n";
        let out = expand_macro_invocations(src, &defs, 2).unwrap();
        assert!(out.contains("let r = 176"), "out={}", out);
        // 内层 quote 结果并入外层宏体后再求值（quote 套 quote，14.2.4(16)）。
        let dep2 = "macro package dep2\nimport std.ast.*\n\
                    public macro M2(x: Tokens): Tokens { quote(quote(\\$x + $x)) }\n";
        let main2 = "macro package outer2\nimport std.ast.*\nimport dep2.*\n\
                     public macro M1(x: Tokens): Tokens { @M2(6) }\n";
        let defs2 = collect_macro_defs(&[dep2, main2]);
        let src2 = "import outer2.*\nmain() { let r = @M1(6) }\n";
        let out2 = expand_macro_invocations(src2, &defs2, 2).unwrap();
        assert!(out2.contains("let r = 6 + 6"), "out2={}", out2);
        // 内层不可见（定义点未 import 其宏包）时不应展开。
        let main3 = "macro package outer3\nimport std.ast.*\n\
                     public macro M(x: Tokens) { @M1(x) }\n";
        let defs3 = collect_macro_defs(&[dep, main3]);
        let src3 = "import outer3.*\nimport dep.*\nmain() { let r = @M(176) }\n";
        let out3 = expand_macro_invocations(src3, &defs3, 2).unwrap();
        assert!(out3.contains("@M(176)"), "内层不可见不应展开: out3={}", out3);
    }

    #[test]
    fn test_expand_nested_invocation_passthrough() {
        // w192a（阶段 A2①）：`@Outer @Inner(...)` 纯透传外层先携带内层调用，
        // 随后内层展开，其 token 序列即外层输入（先内后外）。
        let aux = "macro package ml\nimport std.ast.*\n\
                   public macro Outer(x: Tokens): Tokens { x }\n\
                   public macro Inner(x: Tokens): Tokens { x }\n";
        let defs = collect_macro_defs(&[aux]);
        let src = "import ml.*\nmain() { let r = @Outer @Inner(22+3) }\n";
        let out = expand_macro_invocations(src, &defs, 1).unwrap();
        assert!(out.contains("let r = 22+3"), "out={}", out);
        assert!(!out.contains('@'), "out={}", out);
    }

    #[test]
    fn test_expand_quote_macro_smoke() {
        let aux = "macro package ml\n\
                   import std.ast.*\n\
                   public macro MacroVar(name: Tokens, val: Tokens) {\n\
                     quote(var $name = $val)\n\
                   }\n\
                   public macro Echo(input: Tokens) { quote($input) }\n\
                   public macro Nothing(name: Tokens) { Tokens() }\n";
        let defs = collect_macro_defs(&[aux]);
        assert!(!defs.is_empty());
        let src = "import ml.*\nclass A {\n  @MacroVar[x](1)\n}\n";
        let out = expand_macro_invocations(src, &defs, 1).unwrap();
        assert!(out.contains("var x = 1"), "out={}", out);

        let src2 = "import ml.*\nmain() {\n  @Nothing(y)\n  @Echo(func f() {})\n}\n";
        let out2 = expand_macro_invocations(src2, &defs, 1).unwrap();
        assert!(!out2.contains("@Nothing"), "out2={}", out2);
        assert!(!out2.contains("@Echo"), "out2={}", out2);
        assert!(out2.contains("func f()"), "out2={}", out2);

        let src3 = "import ml.*\n@MacroVar[z](2)\n";
        let out3 = expand_macro_invocations(src3, &defs, 1).unwrap();
        assert!(out3.contains("var z = 2"), "out3={}", out3);
    }

    #[test]
    fn test_eval_program_translates_logic_body() {
        // w194a：含 Token 构造 / 拼接 / 宏体内嵌套调用的宏体被翻译为可执行程序。
        let aux = "macro package ml\nimport std.ast.*\n\
                   public macro Inner(x: Tokens): Tokens { x }\n\
                   public macro Outer(x: Tokens): Tokens {\n\
                     Token(INTEGER_LITERAL, \"4\") + Token(ADD) + @Inner(x)\n\
                   }\n";
        let defs = collect_macro_defs(&[aux]);
        let def = defs
            .get("Outer")
            .and_then(|v| v.iter().find(|d| matches!(d.body, MacroBody::Eval)))
            .expect("Outer 应登记为 Eval");
        let prog = build_macro_eval_program(&defs, def, &[String::from("66")], &[]).expect("应可翻译").expect("应可翻译");
        assert!(prog.contains("class Tokens"), "prog={}", prog);
        assert!(prog.contains("__cjwasm_token_of(\"4\")"), "prog={}", prog);
        assert!(prog.contains("Tokens(\"+\", 1, [\"+\"])"), "prog={}", prog);
        // 宏体内 `@Inner(x)` → 生成的被调函数调用。
        assert!(prog.contains("__cjwasm_macro_"), "prog={}", prog);
        assert!(prog.contains("Tokens(\"66\", 1, [\"66\"])"), "prog={}", prog);

        // quote 分支 + if/return：翻译为常量 Tokens。
        let aux2 = "macro package m2\nimport std.ast.*\n\
                    public macro IsT(x: Tokens): Tokens {\n\
                      if (x is Tokens) { return quote(true) } else { return quote(false) }\n\
                    }\n";
        let defs2 = collect_macro_defs(&[aux2]);
        let d2 = defs2
            .get("IsT")
            .and_then(|v| v.iter().find(|d| matches!(d.body, MacroBody::Eval)))
            .expect("IsT 应登记为 Eval");
        let prog2 = build_macro_eval_program(&defs2, d2, &[String::from("0")], &[]).expect("应可翻译").expect("应可翻译");
        assert!(prog2.contains("if (x is Tokens)"), "prog2={}", prog2);
        assert!(prog2.contains("Tokens(\"true\", 1, [\"true\"])"), "prog2={}", prog2);

        // 未知种类不猜测：翻译失败（展开时保持原行为）。
        let aux3 = "macro package m3\nimport std.ast.*\n\
                    public macro Bad(x: Tokens): Tokens { Token(NOT_A_KIND) + x }\n";
        let defs3 = collect_macro_defs(&[aux3]);
        if let Some(d3) = defs3
            .get("Bad")
            .and_then(|v| v.iter().find(|d| matches!(d.body, MacroBody::Eval)))
        {
            assert!(
                build_macro_eval_program(&defs3, d3, &[String::from("1")], &[]).unwrap().is_none(),
                "未知种类应拒绝翻译"
            );
        }
    }

    #[test]
    fn test_parse_macro_no_args() {
        let source = "@Deprecated";
        let tokens = tokenize(source);
        let mut parser = Parser::new(tokens);
        let expr = parser.parse_expr().unwrap();

        match expr {
            Expr::Macro { name, args } => {
                assert_eq!(name, "Deprecated");
                assert_eq!(args.len(), 0);
            }
            _ => panic!("Expected macro call, got {:?}", expr),
        }
    }

    #[test]
    fn test_parse_macro_with_args() {
        let source = "@Assert(a, b)";
        let tokens = tokenize(source);
        let mut parser = Parser::new(tokens);
        let expr = parser.parse_expr().unwrap();

        match expr {
            Expr::Macro { name, args } => {
                assert_eq!(name, "Assert");
                assert_eq!(args.len(), 2);

                // 检查参数
                match &args[0] {
                    Expr::Var(v) => assert_eq!(v, "a"),
                    _ => panic!("Expected variable 'a'"),
                }
                match &args[1] {
                    Expr::Var(v) => assert_eq!(v, "b"),
                    _ => panic!("Expected variable 'b'"),
                }
            }
            _ => panic!("Expected macro call, got {:?}", expr),
        }
    }

    #[test]
    fn test_parse_macro_with_complex_args() {
        let source = "@Expect(x + y, 42)";
        let tokens = tokenize(source);
        let mut parser = Parser::new(tokens);
        let expr = parser.parse_expr().unwrap();

        match expr {
            Expr::Macro { name, args } => {
                assert_eq!(name, "Expect");
                assert_eq!(args.len(), 2);

                // 第一个参数是二元表达式
                match &args[0] {
                    Expr::Binary { .. } => {},
                    _ => panic!("Expected binary expression"),
                }

                // 第二个参数是整数字面量
                match &args[1] {
                    Expr::Integer(42) => {},
                    _ => panic!("Expected integer 42"),
                }
            }
            _ => panic!("Expected macro call, got {:?}", expr),
        }
    }

    #[test]
    fn test_parse_source_file_macro() {
        let source = "@sourceFile";
        let tokens = tokenize(source);
        let mut parser = Parser::new(tokens);
        let expr = parser.parse_expr().unwrap();

        match expr {
            Expr::Macro { name, args } => {
                assert_eq!(name, "sourceFile");
                assert_eq!(args.len(), 0);
            }
            _ => panic!("Expected macro call, got {:?}", expr),
        }
    }

    /// @Assert[validator](args) — 前缀方括号属性列表应被平衡跳过。
    #[test]
    fn test_parse_macro_with_bracket_attribute() {
        let source = "@Assert[checkNotNone](a)";
        let tokens = tokenize(source);
        let mut parser = Parser::new(tokens);
        let expr = parser.parse_expr().unwrap();

        match expr {
            Expr::Macro { name, args } => {
                assert_eq!(name, "Assert");
                assert_eq!(args.len(), 1);
            }
            _ => panic!("Expected macro call, got {:?}", expr),
        }
    }

    /// @Assert(a, b, delta: 0.1) — 命名/键值实参应被接纳（只保留 value）。
    #[test]
    fn test_parse_macro_with_named_arg() {
        let source = "@Assert(a, b, delta: 0.1)";
        let tokens = tokenize(source);
        let mut parser = Parser::new(tokens);
        let expr = parser.parse_expr().unwrap();

        match expr {
            Expr::Macro { name, args } => {
                assert_eq!(name, "Assert");
                assert_eq!(args.len(), 3);
            }
            _ => panic!("Expected macro call, got {:?}", expr),
        }
    }

    /// @Called(obj.field = _) — 赋值型实参（mock DSL）应被接纳。
    #[test]
    fn test_parse_macro_with_assignment_arg() {
        let source = "@Called(e.varProp = _)";
        let tokens = tokenize(source);
        let mut parser = Parser::new(tokens);
        let expr = parser.parse_expr().unwrap();

        match expr {
            Expr::Macro { name, args } => {
                assert_eq!(name, "Called");
                assert_eq!(args.len(), 1);
            }
            _ => panic!("Expected macro call, got {:?}", expr),
        }
    }

    /// @On(a.intOpt(_)) — 嵌套调用实参中的 `_` 通配符应被接纳。
    #[test]
    fn test_parse_macro_with_nested_wildcard_arg() {
        let source = "@On(a.intOpt(_))";
        let tokens = tokenize(source);
        let mut parser = Parser::new(tokens);
        let expr = parser.parse_expr().unwrap();

        match expr {
            Expr::Macro { name, args } => {
                assert_eq!(name, "On");
                assert_eq!(args.len(), 1);
            }
            _ => panic!("Expected macro call, got {:?}", expr),
        }
    }

    /// 解析单个宏调用表达式，返回是否成功。
    fn parse_macro_ok(source: &str) -> bool {
        let tokens = tokenize(source);
        let mut parser = Parser::new(tokens);
        parser.parse_expr().is_ok()
    }

    /// w63c：@Assert/@Expect/@PowerAssert 合法文法不应被误拒。
    #[test]
    fn test_assertion_macro_valid_forms() {
        for src in [
            "@Assert(a)",
            "@Assert(a, b)",
            "@Assert(a < b)",
            "@Assert(a < b, delta: d)",
            "@Assert(a <= b, delta: d)",
            "@Assert(a >= b, delta: d)",
            "@Assert(a == b, delta: d)",
            "@Assert(a != b, delta: d)",
            "@Assert(a > b, delta: d)",
            "@Assert(a, b, delta: d)",
            "@Expect(a, b)",
            "@Expect(a < b, delta: d)",
            "@PowerAssert(a < b)",
            "@PowerAssert(a, b, delta: d)",
            "@Assert[checkNotNone](a)",
            "@Assert[nestedThrows]()",
            "@Expect[customAssertion]()",
            "@Assert(a < b, delta: RelativeDelta(absolute: 0.1, relative: 0.01))",
        ] {
            assert!(parse_macro_ok(src), "应接受: {}", src);
        }
    }

    /// w63c：断言宏非法实参形态应被拒绝（对齐 cjc 文法）。
    #[test]
    fn test_assertion_macro_invalid_forms() {
        for src in [
            "@Assert()",
            "@Assert(a, b, c)",
            "@Assert(a, delta: d)",
            "@Assert(a + b, delta: d)",
            "@Assert(a, b, delta: d, )",
            "@Assert(a, b, delta: d, extra: e)",
            "@Assert(a, b, delta: d, delta: d)",
            "@Assert(a, b, delta: d, x3)",
            "@Assert(a < b, delta: d, x3)",
            "@Assert(a, b, delta2: e)",
            "@Assert(a, b, deta: d)",
            "@Expect(a, b, c)",
            "@Expect(a + b, delta: d)",
            "@PowerAssert()",
            "@PowerAssert(true, false, true)",
        ] {
            assert!(!parse_macro_ok(src), "应拒绝: {}", src);
        }
    }

    /// 诊断文案应包含宏名与源码片段（供 `// ASSERT: regex` 匹配）。
    #[test]
    fn test_assertion_macro_diag_includes_call() {
        let source = "@Assert(a, b, c)";
        let tokens = tokenize(source);
        let mut parser = Parser::new(tokens).with_source(source);
        let err = parser.parse_expr().err().expect("应拒绝 3 个位置实参");
        let msg = format!("{}", err);
        assert!(msg.contains("Invalid syntax for @Assert"), "{}", msg);
        assert!(msg.contains("@Assert(a, b, c)"), "{}", msg);
        assert!(msg.contains("| ^"), "{}", msg);
    }

    // ---- w100a：@Derive 展开单测 ----

    fn parse_program_ok(src: &str) -> crate::ast::Program {
        let tokens = tokenize(src);
        let mut parser = Parser::new(tokens).with_source(src);
        parser.parse_program().expect("应解析成功")
    }

    /// 提取 `T.toString` 合成体中的字面量片段（用于检查参与字段）。
    fn to_string_literals(prog: &crate::ast::Program, fq: &str) -> Option<Vec<String>> {
        let f = prog.functions.iter().find(|f| f.name == fq)?;
        let crate::ast::Stmt::Return(Some(crate::ast::Expr::Interpolate(parts))) =
            f.body.first()?
        else {
            return None;
        };
        Some(
            parts
                .iter()
                .filter_map(|p| match p {
                    crate::ast::InterpolatePart::Literal(s) => Some(s.clone()),
                    _ => None,
                })
                .collect(),
        )
    }

    #[test]
    fn test_derive_to_string_synthesizes_method() {
        let prog = parse_program_ok(
            "@Derive[ToString]\nstruct S {\n    let a = 1\n    let b = \"2\"\n}\n",
        );
        assert!(prog.functions.iter().any(|f| f.name == "S.toString"));
        let lits = to_string_literals(&prog, "S.toString").expect("应合成 toString 插值体");
        assert_eq!(lits.first().map(String::as_str), Some("S("));
        assert_eq!(lits.last().map(String::as_str), Some(")"));
        assert!(lits.iter().any(|s| s == "a: "));
        assert!(lits.iter().any(|s| s == "b: "));
    }

    #[test]
    fn test_derive_exclude_skips_field() {
        let prog = parse_program_ok(
            "@Derive[ToString]\nstruct S {\n    let a = 1\n    @DeriveExclude\n    let b = \"2\"\n}\n",
        );
        let lits = to_string_literals(&prog, "S.toString").expect("应合成 toString 插值体");
        assert!(lits.iter().any(|s| s == "a: "), "{:?}", lits);
        assert!(!lits.iter().any(|s| s == "b: "), "被排除字段不应出现: {:?}", lits);
    }

    /// w103b：泛型 struct 也展开派生。合成方法的 this/o 类型保留类型形参
    /// （`Box<T>`），待 monomorph 的泛型结构体方法特化按实例化代入为
    /// `Box$Int64.toString`；字面量前缀仍为主体名 `Box(`。
    #[test]
    fn test_derive_generic_to_string_keeps_type_param() {
        let prog = parse_program_ok(
            "@Derive[ToString, Equatable]\nstruct Box<T> {\n    let value: T\n}\n",
        );
        let f = prog
            .functions
            .iter()
            .find(|f| f.name == "Box.toString")
            .expect("泛型 struct 应合成 toString");
        let expect_self = crate::ast::Type::Struct(
            "Box".to_string(),
            vec![crate::ast::Type::TypeParam("T".to_string())],
        );
        assert_eq!(f.params[0].ty, expect_self, "this 类型应为 Box<T>");
        let lits = to_string_literals(&prog, "Box.toString").expect("应合成插值体");
        assert_eq!(lits.first().map(String::as_str), Some("Box("));
        assert!(lits.iter().any(|s| s == "value: "), "{:?}", lits);
        let eq = prog
            .functions
            .iter()
            .find(|f| f.name == "Box.op_eq")
            .expect("泛型 struct 应合成 op_eq");
        assert_eq!(
            eq.params[1].ty, expect_self,
            "op_eq 的 o 类型应为 Box<T>"
        );
    }

    // ---- w102b：@DeriveOrder 校验 与 @DeriveInclude 顺序位 ----

    fn mk_field(name: &str) -> crate::ast::FieldDef {
        crate::ast::FieldDef {
            name: name.to_string(),
            ty: crate::ast::Type::Int64,
            default: None,
            is_mut: false,
            is_static: false,
            decl_kw: true,
            is_const: false,
            visibility: crate::ast::Visibility::Internal,
        }
    }

    #[test]
    fn test_validate_derive_order_reports_errors() {
        let fields = vec![mk_field("a"), mk_field("b")];
        let excl = std::collections::HashSet::new();
        // 重复成员
        assert!(super::validate_derive_order(
            &["a".into(), "a".into(), "b".into()],
            &fields,
            &excl,
            &[]
        )
        .is_err());
        // 不存在成员
        assert!(super::validate_derive_order(
            &["a".into(), "z".into()],
            &fields,
            &excl,
            &[]
        )
        .is_err());
        // 未覆盖全部参与成员
        assert!(super::validate_derive_order(&["a".into()], &fields, &excl, &[]).is_err());
        // 合法完整列表
        assert!(super::validate_derive_order(
            &["b".into(), "a".into()],
            &fields,
            &excl,
            &[]
        )
        .is_ok());
    }

    #[test]
    fn test_derive_ordered_member_names_places_include_at_order_slot() {
        let fields = vec![mk_field("a"), mk_field("b"), mk_field("c")];
        let mut excl = std::collections::HashSet::new();
        excl.insert("b".to_string());
        let included = vec!["d".to_string()];
        let order = vec!["d".to_string(), "c".to_string(), "a".to_string()];
        let names =
            super::derive_ordered_member_names(&fields, &excl, &included, Some(&order));
        assert_eq!(
            names,
            vec!["d".to_string(), "c".to_string(), "a".to_string()]
        );
    }

    #[test]
    fn test_derive_equatable_synthesizes_ops() {
        let prog = parse_program_ok(
            "@Derive[Equatable]\nstruct P {\n    let x = 1\n}\n",
        );
        assert!(prog.functions.iter().any(|f| f.name == "P.op_eq"));
        assert!(prog.functions.iter().any(|f| f.name == "P.op_ne"));
    }

    // ---- w101a：@Derive[Hashable]/[Comparable] + class 展开单测 ----

    /// 递归收集表达式树中所有无参 `.hashCode()` 调用的接收者（按出现顺序）。
    fn collect_hash_code_receivers(e: &crate::ast::Expr, out: &mut Vec<String>) {
        match e {
            crate::ast::Expr::MethodCall {
                object,
                method,
                args,
                named_args,
                ..
            } => {
                if method == "hashCode" && args.is_empty() && named_args.is_empty() {
                    out.push(format!("{:?}", object));
                }
                collect_hash_code_receivers(object, out);
                for a in args {
                    collect_hash_code_receivers(a, out);
                }
            }
            crate::ast::Expr::Binary { left, right, .. } => {
                collect_hash_code_receivers(left, out);
                collect_hash_code_receivers(right, out);
            }
            _ => {}
        }
    }

    /// 收集语句序列中（Assign 右值 / return 值 / match 各臂体内）的 `.hashCode()`
    /// 接收者，按出现顺序。
    fn collect_hash_receivers_in_stmts(stmts: &[crate::ast::Stmt], out: &mut Vec<String>) {
        for s in stmts {
            match s {
                crate::ast::Stmt::Assign { value, .. } => {
                    collect_hash_code_receivers(value, out)
                }
                crate::ast::Stmt::Return(Some(v)) => collect_hash_code_receivers(v, out),
                crate::ast::Stmt::Expr(crate::ast::Expr::Match { arms, .. }) => {
                    for arm in arms {
                        if let crate::ast::Expr::Block(inner, _) = arm.body.as_ref() {
                            collect_hash_receivers_in_stmts(inner, out);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    #[test]
    fn test_derive_hashable_struct_mixes_fields_in_order() {
        let prog = parse_program_ok(
            "@Derive[Hashable]\nstruct S {\n    let a = 1\n    let b = \"2\"\n    @DeriveExclude\n    let c = 3\n}\n",
        );
        let f = prog.functions.iter().find(|f| f.name == "S.hashCode").expect("应合成 hashCode");
        // 首语句为 `var __hash_acc: Int64 = 种子`。
        assert!(
            matches!(
                &f.body[0],
                crate::ast::Stmt::Var {
                    ty: Some(crate::ast::Type::Int64),
                    ..
                }
            ),
            "首语句应为 Int64 累加变量，得到 {:?}",
            f.body[0]
        );
        // 末语句为 `return __hash_acc`。
        assert!(
            matches!(&f.body[f.body.len() - 1], crate::ast::Stmt::Return(Some(crate::ast::Expr::Var(n))) if n == "__hash_acc"),
            "末语句应返回累加变量，得到 {:?}",
            f.body[f.body.len() - 1]
        );
        let mut recv = Vec::new();
        collect_hash_receivers_in_stmts(&f.body, &mut recv);
        // 两个参与字段 a、b（c 被排除），按声明序经 .hashCode() 混入。
        assert_eq!(recv.len(), 2, "{:?}", recv);
        assert!(recv[0].contains("\"a\""), "{:?}", recv);
        assert!(recv[1].contains("\"b\""), "{:?}", recv);
        assert_eq!(f.return_type, Some(crate::ast::Type::Int64));
    }

    #[test]
    fn test_derive_hashable_enum_mixes_discriminant_then_payload() {
        let prog = parse_program_ok(
            "@Derive[Hashable]\nenum E {\n    | A\n    | B\n    | C(Int64)\n}\n",
        );
        let f = prog.functions.iter().find(|f| f.name == "E.hashCode").expect("应合成 hashCode");
        // 体中含 `match(this)` 语句。
        let arms = f.body.iter().find_map(|s| match s {
            crate::ast::Stmt::Expr(crate::ast::Expr::Match { arms, .. }) => Some(arms),
            _ => None,
        });
        let arms = arms.expect("hashCode 应含 match(this)");
        assert_eq!(arms.len(), 3);
        // 每个变体先混入判别式（0/1/2），再混入载荷：首个 .hashCode() 接收者即判别式整数。
        for (i, arm) in arms.iter().enumerate() {
            let crate::ast::Expr::Block(stmts, _) = arm.body.as_ref() else {
                panic!("match 臂体应为块");
            };
            let mut recv = Vec::new();
            collect_hash_receivers_in_stmts(stmts, &mut recv);
            assert!(!recv.is_empty(), "变体 {} 混入式应含判别式", i);
            assert!(
                recv[0] == format!("{:?}", crate::ast::Expr::Integer(i as i64)),
                "首个混入项应为判别式 {}，得到 {:?}",
                i,
                recv[0]
            );
        }
    }


    #[test]
    fn test_derive_comparable_struct_synthesizes_compare_and_ops() {
        let prog = parse_program_ok(
            "@Derive[Comparable]\nstruct S {\n    let a = 1\n    let b = 2\n}\n",
        );
        for n in [
            "S.compare", "S.op_lt", "S.op_le", "S.op_gt", "S.op_ge", "S.op_eq", "S.op_ne",
        ] {
            assert!(prog.functions.iter().any(|f| f.name == n), "缺少 {}", n);
        }
        let cmp = prog.functions.iter().find(|f| f.name == "S.compare").unwrap();
        assert_eq!(
            cmp.return_type,
            Some(crate::ast::Type::Struct("Ordering".to_string(), vec![]))
        );
    }

    #[test]
    fn test_derive_comparable_enum_synthesizes_compare_and_ops() {
        let prog = parse_program_ok(
            "@Derive[Comparable]\nenum E {\n    | A\n    | B(Int64)\n}\n",
        );
        for n in ["E.compare", "E.op_lt", "E.op_le", "E.op_gt", "E.op_ge", "E.op_eq", "E.op_ne"] {
            assert!(prog.functions.iter().any(|f| f.name == n), "缺少 {}", n);
        }
    }

    #[test]
    fn test_derive_class_expands_into_class_methods() {
        // class 派生方法按原生类方法形态并入 ClassDef.methods（非 program.functions）。
        let prog = parse_program_ok(
            "@Derive[ToString]\n@Derive[Comparable]\nclass C {\n    C(let a: Int64) {}\n}\n",
        );
        let cls = prog.classes.iter().find(|c| c.name == "C").expect("应有类 C");
        let names: Vec<&str> = cls.methods.iter().map(|m| m.func.name.as_str()).collect();
        for n in ["C.toString", "C.compare", "C.op_lt", "C.op_eq"] {
            assert!(names.contains(&n), "类方法缺少 {}: {:?}", n, names);
        }
        // 不应重复落到 program.functions（避免与类方法派发口径冲突）。
        assert!(!prog.functions.iter().any(|f| f.name == "C.toString"));
    }

    #[test]
    fn test_derive_generic_class_expands_with_type_params() {
        // w104c：泛型 class 也展开派生，合成方法首形参类型带 TypeParam，
        // 供 monomorph 的泛型类方法特化代入实际类型实参。
        let prog = parse_program_ok(
            "@Derive[ToString, Equatable]\nclass Holder<T> {\n    Holder(let item: T) {}\n}\n",
        );
        let cls = prog.classes.iter().find(|c| c.name == "Holder").expect("应有类 Holder");
        let f = cls
            .methods
            .iter()
            .find(|m| m.func.name == "Holder.toString")
            .expect("泛型 class 应合成 toString");
        assert_eq!(
            f.func.params[0].ty,
            crate::ast::Type::Struct(
                "Holder".to_string(),
                vec![crate::ast::Type::TypeParam("T".to_string())]
            )
        );
        assert!(cls.methods.iter().any(|m| m.func.name == "Holder.op_eq"));
    }
}
