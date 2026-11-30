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

        Ok(Expr::Macro { name, args })
    }
}

/// 是否为 unittest 断言宏（@Assert/@Expect/@PowerAssert）——需要实参文法校验。
fn is_unittest_assertion_macro(name: &str) -> bool {
    matches!(name, "Assert" | "Expect" | "PowerAssert")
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
    for f in derive_ordered_fields(fields, excluded, order) {
        if !first {
            parts.push(crate::ast::InterpolatePart::Literal(", ".to_string()));
        }
        first = false;
        parts.extend(derive_named_value_parts(&f.name, derive_this_field(&f.name)));
    }
    for p in included_props {
        if !first {
            parts.push(crate::ast::InterpolatePart::Literal(", ".to_string()));
        }
        first = false;
        parts.extend(derive_named_value_parts(p, derive_this_field(p)));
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

/// struct/class 派生展开入口。`derives` 为 `@Derive[...]` 的接口名列表。
/// 仅当类型非泛型时才展开（泛型派生留待后续期）。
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
    if !type_params.is_empty() {
        return out;
    }
    let has = |n: &str| derives.iter().any(|d| d == n);
    let type_args: Vec<crate::ast::Type> = Vec::new();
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
    if has("Equatable") {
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
    if !type_params.is_empty() {
        return out;
    }
    let has = |n: &str| derives.iter().any(|d| d == n);
    let type_args: Vec<crate::ast::Type> = Vec::new();
    if has("ToString") && !derive_has_method(&format!("{}.toString", type_name), methods, pending) {
        out.push(build_enum_to_string(
            type_name,
            &type_args,
            variants,
            included_props,
        ));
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

    #[test]
    fn test_derive_equatable_synthesizes_ops() {
        let prog = parse_program_ok(
            "@Derive[Equatable]\nstruct P {\n    let x = 1\n}\n",
        );
        assert!(prog.functions.iter().any(|f| f.name == "P.op_eq"));
        assert!(prog.functions.iter().any(|f| f.name == "P.op_ne"));
    }
}
