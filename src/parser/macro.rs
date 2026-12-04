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
