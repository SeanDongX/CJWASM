//! 语句解析：parse_stmt、parse_stmts、parse_stmts_until_case_or_rbrace、assign_target_to_expr、expr_to_assign_target。

use super::{ParseError, ParseErrorAt, Parser};
use crate::ast::{AssignTarget, BinOp, Expr, Pattern, Stmt, Type, Visibility};
use crate::lexer::Token;

impl Parser {
    /// 跳过成对分组 `open ... close`（支持嵌套），若当前 token 不是 `open` 则什么也不做。
    /// 用于宏调用的 `[...]` 输入与 `(...)` 参数：内容可能是任意语法，只做平衡消费。
    fn skip_balanced_group(
        &mut self,
        open: &Token,
        close: &Token,
    ) -> Result<(), ParseErrorAt> {
        if !self.check(open) {
            return Ok(());
        }
        self.advance();
        let mut depth = 1u32;
        while depth > 0 {
            match self.advance() {
                Some(t)
                    if std::mem::discriminant(&t) == std::mem::discriminant(open) =>
                {
                    depth += 1
                }
                Some(t)
                    if std::mem::discriminant(&t) == std::mem::discriminant(close) =>
                {
                    depth -= 1
                }
                Some(_) => {}
                None => return self.bail(ParseError::UnexpectedEof),
            }
        }
        Ok(())
    }

    /// 将语句列表转换为 Expr：
    /// - 空列表 → 空块（Unit，保留 `if (c) {}` 的空分支语义，不再折叠为整数字面量 0）
    /// - 只有一条 Expr 语句且无前置语句 → 直接使用该表达式
    /// - 最后一条是 Expr 语句 → Block(前置语句, Some(最后的表达式))
    /// - 其他情况 → Block(所有语句, None)，保留 return/let 等
    pub(crate) fn stmts_to_block_expr(stmts: Vec<Stmt>) -> Box<Expr> {
        if stmts.is_empty() {
            // 4.3(15)：空分支的类型为 Unit。此前折叠为 `0` 会让 `if (c) {1} else {}`
            // 两分支都被视为整数，掩盖“Int64 与 Unit 无公共超类型”的负例。
            return Box::new(Expr::Block(Vec::new(), None));
        }
        let last_is_expr = matches!(stmts.last(), Some(Stmt::Expr(_)));
        if last_is_expr {
            let mut stmts = stmts;
            let last = stmts.pop().unwrap();
            let result = if let Stmt::Expr(e) = last {
                Some(Box::new(e))
            } else {
                unreachable!()
            };
            if stmts.is_empty() {
                result.unwrap()
            } else {
                Box::new(Expr::Block(stmts, result))
            }
        } else {
            Box::new(Expr::Block(stmts, None))
        }
    }

    /// 解析语句列表
    pub(crate) fn parse_stmts(&mut self) -> Result<Vec<Stmt>, ParseErrorAt> {
        self.parse_stmts_with_lines().map(|(s, _)| s)
    }

    /// w60a：同 `parse_stmts`，但额外返回每条顶层语句的起始行号（供未捕获异常
    /// 栈打印源码行）。行号取自语句首 token 的 line 字段。
    pub(crate) fn parse_stmts_with_lines(
        &mut self,
    ) -> Result<(Vec<Stmt>, Vec<usize>), ParseErrorAt> {
        let mut stmts = Vec::new();
        let mut lines = Vec::new();
        // 规范 4(1)：表达式由操作数+操作符组成；两个相邻表达式/语句之间
        // 必须由 `;` 或换行分隔。同一行内直接相邻的语句非法。
        let mut need_sep = false;
        while !self.check(&Token::RBrace) && self.peek().is_some() {
            if self.check(&Token::Semicolon) {
                self.advance();
                need_sep = false;
                continue;
            }
            // 规范 4(1)：相邻表达式必须由操作符或 `;`/换行分隔。尾随 Lambda
            // （`f() { x => ... }`）已在 parse_expr 的后缀循环内消费；回到语句层时
            // 若同一行直接出现 `{`，它必定是新一条语句的起始（如两个相邻 Lambda
            // 字面量 `{ => a } { => b }`，4(1) 明确非法），故不再对 `{` 例外。
            // 无 source（如部分单元测试）时无法判定换行，跳过检查。
            if need_sep && !self.source.is_empty() && !self.newline_before_current() {
                return self.bail(ParseError::UnexpectedToken(
                    self.peek().cloned().unwrap_or(Token::Semicolon),
                    "语句之间缺少分隔符（`;` 或换行）".to_string(),
                ));
            }
            // at() 返回 (起始字节偏移, 结束偏移)；由偏移反算 1-based 源码行号。
            let (stmt_off, _) = self.at();
            let stmt_line = if self.source.is_empty() {
                0
            } else {
                let end = stmt_off.min(self.source.len());
                1 + self.source[..end].matches('\n').count()
            };
            stmts.push(self.parse_stmt()?);
            lines.push(stmt_line);
            need_sep = true;
        }
        Ok((stmts, lines))
    }

    /// 解析语句直到遇到 case 或 }（用于 match 臂 body）
    pub(crate) fn parse_stmts_until_case_or_rbrace(&mut self) -> Result<Vec<Stmt>, ParseErrorAt> {
        let mut stmts = Vec::new();
        while !self.check(&Token::RBrace)
            && !matches!(self.peek(), Some(Token::Case))
            && !self.check(&Token::Comma)
            && self.peek().is_some()
        {
            if self.check(&Token::Semicolon) {
                self.advance();
                continue;
            }
            stmts.push(self.parse_stmt()?);
        }
        Ok(stmts)
    }

    /// 无类型标注的 let/var 直接绑定 Lambda 时，若 Lambda 参数混用“带标注/省略标注”，
    /// 编译器无法从上下文推断省略参数的类型，需报错（5.5(10)）。
    fn check_unannotated_lambda_binding(
        &mut self,
        ty: &Option<Type>,
        value: &Expr,
        value_start: usize,
    ) -> Result<(), ParseErrorAt> {
        if ty.is_none()
            && matches!(value, Expr::Lambda { .. })
            && self.lambda_tokens_mixed_annotations(value_start)
        {
            return self.bail(ParseError::UnknownType(
                "无法从上下文推断 Lambda 参数类型：参数类型标注必须全部省略或全部标注"
                    .to_string(),
            ));
        }
        Ok(())
    }

    /// 扫描 `[value_start, self.pos)` 中的 `{ params => ... }`，判断参数是否混用类型标注。
    ///
    /// 仅做 token 级判定：按顶层逗号切分参数，参数名后出现顶层 `:` 视为带标注；
    /// 泛型 `<>`、括号/方括号内的逗号与冒号不计入顶层。
    fn lambda_tokens_mixed_annotations(&self, value_start: usize) -> bool {
        let end = self.pos.min(self.tokens.len());
        if value_start >= end {
            return false;
        }
        let toks: Vec<&Token> = (value_start..end).map(|i| &self.tokens[i].1).collect();
        if !matches!(toks.first(), Some(Token::LBrace)) {
            return false;
        }
        let mut any_annot = false;
        let mut any_unannot = false;
        let mut has_name = false;
        let mut has_colon = false;
        let mut angle = 0i32;
        let mut paren = 0i32;
        let mut bracket = 0i32;
        for tok in toks.iter().skip(1) {
            let top = angle == 0 && paren == 0 && bracket == 0;
            match tok {
                Token::FatArrow if top => {
                    if has_name {
                        if has_colon {
                            any_annot = true;
                        } else {
                            any_unannot = true;
                        }
                    }
                    break;
                }
                Token::Comma if top => {
                    if has_name {
                        if has_colon {
                            any_annot = true;
                        } else {
                            any_unannot = true;
                        }
                    }
                    has_name = false;
                    has_colon = false;
                }
                Token::Colon if top => has_colon = true,
                Token::Lt => angle += 1,
                Token::Gt => angle = (angle - 1).max(0),
                Token::Shr => angle = (angle - 2).max(0),
                Token::LParen => paren += 1,
                Token::RParen => paren = (paren - 1).max(0),
                Token::LBracket => bracket += 1,
                Token::RBracket => bracket = (bracket - 1).max(0),
                Token::Ident(_) | Token::Underscore
                    if top && !has_name && !has_colon =>
                {
                    has_name = true;
                }
                _ => {}
            }
        }
        any_annot && any_unannot
    }

    /// 解析语句
    pub(crate) fn parse_stmt(&mut self) -> Result<Stmt, ParseErrorAt> {
        match self.peek() {
            Some(Token::Let) => {
                self.advance();
                if self.check(&Token::Underscore) {
                    self.advance();
                    let ty = if self.check(&Token::Colon) {
                        self.advance();
                        Some(self.parse_type()?)
                    } else {
                        None
                    };
                    self.expect(Token::Assign)?;
                    let value = self.parse_expr()?;
                    return Ok(Stmt::Let {
                        pattern: Pattern::Wildcard,
                        ty,
                        value,
                    });
                }
                let pattern = if self.check(&Token::LParen) || self.looks_like_variant_pattern() {
                    self.parse_pattern()?
                } else {
                    let first = match self.advance_binding_ident() {
                        Some(name) => name,
                        None => {
                            return self.bail(ParseError::UnexpectedToken(
                                self.peek().cloned().unwrap_or(Token::Ident(String::new())),
                                "变量名或类型名".to_string(),
                            ))
                        }
                    };
                    if self.check(&Token::LBrace) {
                        self.advance();
                        let mut fields = Vec::new();
                        while !self.check(&Token::RBrace) {
                            let fname = match self.advance() {
                                Some(Token::Ident(n)) => n,
                                Some(tok) => {
                                    return self.bail(ParseError::UnexpectedToken(
                                        tok,
                                        "字段名".to_string(),
                                    ))
                                }
                                None => return self.bail(ParseError::UnexpectedEof),
                            };
                            let binding = if self.check(&Token::Colon) {
                                self.advance();
                                match self.advance() {
                                    Some(Token::Ident(n)) => n,
                                    Some(tok) => {
                                        return self.bail(ParseError::UnexpectedToken(
                                            tok,
                                            "绑定名".to_string(),
                                        ))
                                    }
                                    None => return self.bail(ParseError::UnexpectedEof),
                                }
                            } else {
                                fname.clone()
                            };
                            fields.push((fname, Pattern::Binding(binding)));
                            if !self.check(&Token::RBrace) {
                                self.expect(Token::Comma)?;
                            }
                        }
                        self.expect(Token::RBrace)?;
                        Pattern::Struct {
                            name: first,
                            fields,
                        }
                    } else {
                        Pattern::Binding(first)
                    }
                };
                // cjc: let x!: T — `!` 表示确定赋值声明（无初始化式），仅作语法修饰
                if self.check(&Token::Bang) {
                    self.advance();
                }
                let ty = if self.check(&Token::Colon) {
                    self.advance();
                    Some(self.parse_type()?)
                } else {
                    None
                };
                // 支持无初始化的 let 声明: let x: Type（延迟赋值，常见于 try 块前）
                let mut value_start = self.pos;
                let value = if self.check(&Token::Assign) {
                    self.advance();
                    value_start = self.pos;
                    self.parse_expr()?
                } else {
                    if let Some(ref t) = ty {
                        self.default_value_for_type(t)
                    } else {
                        return self.bail(ParseError::UnexpectedToken(
                            self.peek().cloned().unwrap_or(Token::Assign),
                            "类型注解或初始化值".to_string(),
                        ));
                    }
                };
                self.check_unannotated_lambda_binding(&ty, &value, value_start)?;
                self.reject_radix_int_float_init(ty.as_ref(), value_start, &value)?;
                Ok(Stmt::Let { pattern, ty, value })
            }
            Some(Token::Var) => {
                self.advance();
                // var 声明允许元组解构与（单构造器）枚举构造器模式：var C(c) = C(16)。
                // 多构造器枚举的构造器模式不可反驳性由语义检查（irrefutable 规则）拒绝。
                let pattern = if self.check(&Token::LParen) || self.looks_like_variant_pattern() {
                    self.parse_pattern()?
                } else {
                    // cjc: var _ = expr — 求值右侧后丢弃（丢弃绑定）
                    if self.check(&Token::Underscore) {
                        self.advance();
                        Pattern::Wildcard
                    } else {
                        match self.advance_binding_ident() {
                            Some(name) => Pattern::Binding(name),
                            None => {
                                return self.bail(ParseError::UnexpectedToken(
                                    self.peek().cloned().unwrap_or(Token::Assign),
                                    "变量名".to_string(),
                                ))
                            }
                        }
                    }
                };
                // cjc: var x!: T — `!` 表示确定赋值声明（无初始化式），仅作语法修饰
                if self.check(&Token::Bang) {
                    self.advance();
                }
                let ty = if self.check(&Token::Colon) {
                    self.advance();
                    Some(self.parse_type()?)
                } else {
                    None
                };
                // 支持无初始化的变量声明: var x: Int64
                let mut value_start = self.pos;
                let value = if self.check(&Token::Assign) {
                    self.advance();
                    value_start = self.pos;
                    self.parse_expr()?
                } else {
                    // 无初始化值，使用类型的默认值
                    if let Some(ref t) = ty {
                        self.default_value_for_type(t)
                    } else {
                        return self.bail(ParseError::UnexpectedToken(
                            self.peek().cloned().unwrap_or(Token::Assign),
                            "类型注解或初始化值".to_string(),
                        ));
                    }
                };
                self.check_unannotated_lambda_binding(&ty, &value, value_start)?;
                self.reject_radix_int_float_init(ty.as_ref(), value_start, &value)?;
                Ok(Stmt::Var { pattern, ty, value })
            }
            Some(Token::Return) => {
                self.advance();
                // 裸 `return`（无表达式）在 match 分支体中会直接遇到下一 `case`/`,`/`}`，
                // 与 parse_stmts_until_case_or_rbrace 的终止集一致，均视为无返回值返回。
                if self.check(&Token::RBrace)
                    || self.check(&Token::Semicolon)
                    || self.check(&Token::Case)
                    || self.check(&Token::Comma)
                {
                    Ok(Stmt::Return(None))
                } else {
                    let expr = self.parse_expr()?;
                    // `return lhs = rhs`：赋值表达式返回 Unit，脱糖为块内赋值
                    let bin_op = match self.peek() {
                        Some(Token::Assign) => Some(None),
                        Some(Token::PlusEq) => Some(Some(BinOp::Add)),
                        Some(Token::MinusEq) => Some(Some(BinOp::Sub)),
                        Some(Token::StarEq) => Some(Some(BinOp::Mul)),
                        Some(Token::SlashEq) => Some(Some(BinOp::Div)),
                        Some(Token::PercentEq) => Some(Some(BinOp::Mod)),
                        _ => None,
                    };
                    if let Some(op) = bin_op {
                        self.advance();
                        let rhs = self.parse_expr()?;
                        let target = self.expr_to_assign_target(expr)?;
                        let mut stmts: Vec<Stmt> = Vec::new();
                        let assign = match op {
                            None => Stmt::Assign { target, value: rhs },
                            Some(bin) => {
                                let (prelude, assign) = self.desugar_compound_assign(target, bin, rhs);
                                stmts = prelude;
                                assign
                            }
                        };
                        stmts.push(assign);
                        Ok(Stmt::Return(Some(Expr::Block(stmts, None))))
                    } else {
                        Ok(Stmt::Return(Some(expr)))
                    }
                }
            }
            Some(Token::While) => {
                self.advance();
                let is_paren_let =
                    self.check(&Token::LParen) && matches!(self.peek_next(), Some(Token::Let));
                let is_paren_chain = self.check(&Token::LParen) && self.paren_cond_has_let_pattern();
                let is_let = self.check(&Token::Let);
                if is_paren_let || is_paren_chain {
                    // w239a：cjc 允许 `while (let p <- e && let q <- f)`（官方
                    // collection/linked_list.cj）以及布尔项位于 let 项之前的混合形态。
                    // 按 if-let 同样的方式收集条件项；多项时脱糖为
                    // `loop { if <链> { body } else { break } }`，短路语义与作用域由
                    // 嵌套 IfLet/If 自然保证。
                    let mut terms = self.parse_cond_terms()?;
                    self.expect(Token::LBrace)?;
                    let body = self.parse_stmts()?;
                    self.expect(Token::RBrace)?;
                    if terms.len() == 1 {
                        match terms.pop() {
                            Some((_, Some(pattern), expr)) => {
                                return Ok(Stmt::WhileLet {
                                    pattern,
                                    expr: Box::new(expr),
                                    body,
                                });
                            }
                            Some((_, None, cond)) => {
                                return Ok(Stmt::While {
                                    cond,
                                    body,
                                });
                            }
                            None => unreachable!(),
                        }
                    }
                    let then_b = Box::new(Expr::Block(body, None));
                    let else_b = Some(Box::new(Expr::Block(vec![Stmt::Break], None)));
                    let cond = Self::build_if_let_chain(&terms, then_b, else_b);
                    Ok(Stmt::Loop {
                        body: vec![Stmt::Expr(cond)],
                    })
                } else if is_let {
                    self.advance();
                    let pattern = self.parse_pattern()?;
                    if !self.check(&Token::Assign) && !self.check(&Token::LeftArrow) {
                        return self.bail(ParseError::UnexpectedToken(
                            self.peek().cloned().unwrap_or(Token::Assign),
                            "`=` 或 `<-`".to_string(),
                        ));
                    }
                    self.advance();
                    // 非括号 while-let 主体后紧跟 `{` 是循环体，禁止尾随 `{` 当作 lambda
                    let saved_no_lambda = self.no_trailing_lambda;
                    self.no_trailing_lambda = true;
                    let subject = self.parse_match_subject();
                    self.no_trailing_lambda = saved_no_lambda;
                    let expr = Box::new(subject?);
                    self.expect(Token::LBrace)?;
                    let body = self.parse_stmts()?;
                    self.expect(Token::RBrace)?;
                    Ok(Stmt::WhileLet {
                        pattern,
                        expr,
                        body,
                    })
                } else {
                    // G 类（4.5.2(1)）：while 条件必须用括号包裹，裸条件 `while cond {` 为编译错误。
                    self.expect(Token::LParen)?;
                    let cond = self.parse_expr()?;
                    self.expect(Token::RParen)?;
                    self.expect(Token::LBrace)?;
                    let body = self.parse_stmts()?;
                    self.expect(Token::RBrace)?;
                    Ok(Stmt::While { cond, body })
                }
            }
            Some(Token::For) => {
                self.advance();
                let has_paren = self.check(&Token::LParen);
                if has_paren {
                    self.advance();
                }
                let (var, tuple_vars, binding_pattern) = if self.check(&Token::LParen) {
                    self.advance();
                    let mut patterns = Vec::new();
                    loop {
                        // 元组元素可为简单名、_ 或嵌套模式（如 (Foo(x), _)）
                        patterns.push(self.parse_pattern()?);
                        if self.check(&Token::RParen) {
                            self.advance();
                            break;
                        }
                        if !self.check(&Token::Comma) {
                            return self.bail(ParseError::UnexpectedToken(
                                self.peek().cloned().unwrap_or(Token::Comma),
                                "`,` 或 `)`".to_string(),
                            ));
                        }
                        self.advance();
                    }
                    let all_simple = patterns
                        .iter()
                        .all(|p| matches!(p, Pattern::Binding(_) | Pattern::Wildcard));
                    if all_simple {
                        let names = patterns
                            .into_iter()
                            .map(|p| match p {
                                Pattern::Binding(n) => n,
                                _ => "_".to_string(),
                            })
                            .collect();
                        ("__for_tuple_destr".to_string(), names, None)
                    } else {
                        (
                            "__for_pat".to_string(),
                            Vec::new(),
                            Some(Pattern::Tuple(patterns)),
                        )
                    }
                } else if matches!(
                    self.peek(),
                    Some(Token::Ident(_))
                        | Some(Token::Some)
                        | Some(Token::None)
                        | Some(Token::Ok)
                        | Some(Token::Err)
                        | Some(Token::Underscore)
                ) && (matches!(self.peek_next(), Some(Token::LParen))
                    || matches!(
                        self.peek(),
                        Some(Token::Some)
                            | Some(Token::None)
                            | Some(Token::Ok)
                            | Some(Token::Err)
                    ))
                {
                    // 解构模式循环变量：for (Foo(i) in ...)
                    let pattern = self.parse_pattern()?;
                    match pattern {
                        Pattern::Binding(n) => (n, Vec::new(), None),
                        other => ("__for_pat".to_string(), Vec::new(), Some(other)),
                    }
                } else {
                    let v = match self.advance() {
                        Some(Token::Ident(name)) => name,
                        Some(Token::Underscore) => "_".to_string(),
                        // 允许关键字作为循环变量名（如 `loop`）
                        Some(Token::Loop) => "loop".to_string(),
                        Some(tok) => {
                            return self
                                .bail(ParseError::UnexpectedToken(tok, "循环变量名".to_string()))
                        }
                        None => return self.bail(ParseError::UnexpectedEof),
                    };
                    (v, Vec::new(), None)
                };
                self.expect(Token::In)?;
                // 非括号 for 的迭代表达式后 `{` 是循环体，禁止尾随 `{` 当作 lambda
                let saved_no_lambda = self.no_trailing_lambda;
                if !has_paren {
                    self.no_trailing_lambda = true;
                }
                let iterable = self.parse_for_iterable()?;
                // cjc 4.5.1(9)：for (x in iter where cond) { ... } —— where 是逐元素
                // 过滤条件（模式守卫），此前被解析后静默丢弃导致过滤失效。这里保留
                // 条件，稍后降糖为循环体首部的 `if (!cond) { continue }`。
                let guard = if self.check(&Token::Where) {
                    self.advance();
                    Some(self.parse_expr()?)
                } else {
                    None
                };
                self.no_trailing_lambda = saved_no_lambda;
                if has_paren {
                    self.expect(Token::RParen)?;
                }
                self.expect(Token::LBrace)?;
                let mut body = self.parse_stmts()?;
                self.expect(Token::RBrace)?;
                // 前缀语句（元组元素绑定 / 解构模式绑定）必须在 where 条件求值前执行，
                // 因为条件可引用这些新绑定的名字。记录前缀长度作为 guard 插入点。
                let mut prelude_len = 0usize;
                if !tuple_vars.is_empty() {
                    let mut prefix = Vec::new();
                    for (i, name) in tuple_vars.into_iter().enumerate() {
                        if name != "_" {
                            prefix.push(Stmt::Let {
                                pattern: Pattern::Binding(name.clone()),
                                ty: None,
                                value: Expr::TupleIndex {
                                    object: Box::new(Expr::Var(var.clone())),
                                    index: i as u32,
                                    from_source: false,
                                },
                            });
                        }
                    }
                    prelude_len = prefix.len();
                    prefix.extend(body);
                    body = prefix;
                }
                if let Some(pat) = binding_pattern {
                    // 解构模式：插入 let <pattern> = __for_pat
                    body.insert(
                        0,
                        Stmt::Let {
                            pattern: pat,
                            ty: None,
                            value: Expr::Var(var.clone()),
                        },
                    );
                    prelude_len += 1;
                }
                if let Some(g) = guard {
                    // 降糖：`for (x in it where g) { body }` →
                    // `for (x in it) { <prelude>; if (g) { } else { continue }; body }`
                    // 条件直接用 g（不再包 `g == true`：`==` 不可结合，会与
                    // `where a == b` 形成链式比较误报）。g 非 Bool 的拒收属
                    // `if` 条件类型核验的既有缺口，暂按残余申报。
                    body.insert(
                        prelude_len,
                        Stmt::Expr(Expr::If {
                            cond: Box::new(g),
                            then_branch: Box::new(Expr::Block(vec![], None)),
                            else_branch: Some(Box::new(Expr::Block(vec![Stmt::Continue], None))),
                        }),
                    );
                }
                Ok(Stmt::For {
                    var,
                    iterable,
                    body,
                })
            }
            Some(Token::Break) => {
                self.advance();
                Ok(Stmt::Break)
            }
            Some(Token::Continue) => {
                self.advance();
                Ok(Stmt::Continue)
            }
            Some(Token::Loop) => {
                self.advance();
                self.expect(Token::LBrace)?;
                let body = self.parse_stmts()?;
                self.expect(Token::RBrace)?;
                Ok(Stmt::Loop { body })
            }
            Some(Token::Unsafe) => {
                self.advance();
                self.expect(Token::LBrace)?;
                let body = self.parse_stmts()?;
                self.expect(Token::RBrace)?;
                Ok(Stmt::UnsafeBlock { body })
            }
            Some(Token::Do) => {
                self.advance();
                self.expect(Token::LBrace)?;
                let body = self.parse_stmts()?;
                self.expect(Token::RBrace)?;
                self.expect(Token::While)?;
                // G 类（4.5.3(1)）：do-while 条件必须用括号包裹，`do { } while cond` 为编译错误。
                self.expect(Token::LParen)?;
                let cond = self.parse_expr()?;
                self.expect(Token::RParen)?;
                Ok(Stmt::DoWhile { body, cond })
            }
            Some(Token::Const) => {
                self.advance();
                if self.check(&Token::Var) || self.check(&Token::Let) {
                    self.advance();
                }
                // cjc: 局部 const func Name(...) { ... } — const 修饰的局部函数声明
                if self.check(&Token::Func) {
                    let mut f = self.parse_function_with_visibility(Visibility::default())?;
                    f.is_const = true;
                    return Ok(Stmt::LocalFunc(f));
                }
                let name = match self.advance_ident() {
                    Some(n) => n,
                    None => {
                        let tok = self.advance().unwrap_or(Token::Semicolon);
                        return self.bail(ParseError::UnexpectedToken(tok, "常量名".to_string()));
                    }
                };
                let ty = if self.check(&Token::Colon) {
                    self.advance();
                    Some(self.parse_type()?)
                } else {
                    None
                };
                self.expect(Token::Assign)?;
                let value = self.parse_expr()?;
                Ok(Stmt::Const { name, ty, value })
            }
            Some(Token::Func) => {
                let f = self.parse_function_with_visibility(Visibility::default())?;
                Ok(Stmt::LocalFunc(f))
            }
            Some(Token::At) => {
                let (at_start, _) = self.at();
                self.advance(); // @
                let name = match self.advance() {
                    Some(Token::Ident(n)) => n,
                    Some(tok) => {
                        return self.bail(ParseError::UnexpectedToken(
                            tok,
                            "宏名称".to_string(),
                        ))
                    }
                    None => return self.bail(ParseError::UnexpectedEof),
                };
                // 可选的宏属性/类型实参列表：@Assert[validator]、@AssertThrows[Exception]
                let has_attr_list = self.check(&Token::LBracket);
                if has_attr_list {
                    self.skip_balanced_mixed()?;
                }
                // 可选的实参列表
                // w63b：@AssertThrows / @ExpectThrows 的 body 须为表达式或块，
                // 解析失败时给出与 cjc 一致的宏语义诊断。
                let has_paren = self.check(&Token::LParen);
                let args = if has_paren {
                    if name == "AssertThrows" || name == "ExpectThrows" {
                        self.parse_throws_macro_args(&name)?
                    } else {
                        self.parse_macro_args(&name, has_attr_list)?
                    }
                } else {
                    Vec::new()
                };
                match name.as_str() {
                    // @Assert(...) / @Expect(...) 保留结构化语句（已有语义/代码生成）
                    "Assert" => {
                        let mut it = args.into_iter();
                        let left = it.next().unwrap_or(Expr::Bool(true));
                        let right = it.next().unwrap_or(Expr::Bool(true));
                        Ok(Stmt::Assert {
                            left,
                            right,
                            line: at_start,
                        })
                    }
                    "Expect" => {
                        let mut it = args.into_iter();
                        let left = it.next().unwrap_or(Expr::Bool(true));
                        let right = it.next().unwrap_or(Expr::Bool(true));
                        Ok(Stmt::Expect {
                            left,
                            right,
                            line: at_start,
                        })
                    }
                    // 其余 unittest 宏（@PowerAssert/@Fail/@AssertThrows/@FailExpect/@On/@Called 等）
                    // 仅做语法接纳，不展开语义。CHIR 对未知宏降级为 Nop。
                    // 继续解析后缀（如 @On(...).returns(0)、@Called(...).times(2)）。
                    _ => {
                        // 声明型宏透明化（第一期不展开）：`@echo func tmp() {}`、
                        // `@MacroWithoutParens var a: Int64 = 0` 等——宏名后的
                        // 声明就是它的输入，按普通局部声明解析（宏定义体忽略）。
                        // 仅对无圆括号实参的形态生效，避免干扰 `@On(...).x(0)`
                        // 这类表达式宏。
                        if args.is_empty()
                            && !has_attr_list
                            && matches!(
                                self.peek(),
                                Some(Token::Func)
                                    | Some(Token::Var)
                                    | Some(Token::Let)
                                    | Some(Token::Const)
                            )
                        {
                            return self.parse_stmt();
                        }
                        // 14.2.2(1)(3)(14)：无圆括号宏调用的输入必须是「声明」或
                        // 「宏调用表达式」（macroInputExprWithoutParens）。宏后既无
                        // `(...)` 实参，其后随 token 也不是声明/嵌套宏/λ 块时，按 cjc
                        // 报「expected declaration」（a01_03/04、a14_02..07、a03_03）。
                        if !has_paren {
                            let ok = match self.peek() {
                                Some(Token::At) => true, // 嵌套宏调用表达式作为输入
                                // 限定宏名 `@pkg.macro...`：由后续后缀解析消费 `.` 段，
                                // 不在此处按无括号输入校验（03_scope a01_08 正例）。
                                Some(Token::Dot) => true,
                                // 无属性列表的裸宏位于语句块末尾（后随 `}`/EOF）：一期
                                // 容忍为“无输入宏”，由 w42a 语义校验兜底未声明宏名。
                                Some(Token::RBrace) if !has_attr_list => true,
                                None if !has_attr_list => true,
                                Some(Token::LBrace) => self.brace_starts_lambda(),
                                Some(Token::Func)
                                | Some(Token::Var)
                                | Some(Token::Let)
                                | Some(Token::Const)
                                | Some(Token::Class)
                                | Some(Token::Struct)
                                | Some(Token::Enum)
                                | Some(Token::Interface)
                                | Some(Token::Extend)
                                | Some(Token::Operator)
                                | Some(Token::Static)
                                | Some(Token::Prop)
                                | Some(Token::Macro)
                                | Some(Token::Init)
                                | Some(Token::Mut)
                                | Some(Token::Unsafe) => true,
                                Some(t) if crate::parser::is_modifier_keyword_token(Some(t)) => true,
                                _ => false,
                            };
                            if !ok {
                                let (s, e) = self.at();
                                let found = found_token_desc(self.peek());
                                return self.bail_at(
                                    ParseError::Message(format!(
                                        "expected declaration, found {}",
                                        found
                                    )),
                                    (s, e),
                                );
                            }
                        }
                        let mut all_args = args;
                        // 宏的尾随块参数：@EnsurePreparedToMock { => ... }
                        if self.check(&Token::LBrace) && self.brace_starts_lambda() {
                            all_args.push(self.parse_primary()?);
                        }
                        let expr = self.parse_postfix_from_expr(Expr::Macro {
                            name,
                            args: all_args,
                        })?;
                        Ok(Stmt::Expr(expr))
                    }
                }
            }
            // cjc: `_ = expr` 丢弃赋值——求值右侧后丢弃
            Some(Token::Underscore) => {
                self.advance();
                self.expect(Token::Assign)?;
                let value = self.parse_expr()?;
                Ok(Stmt::Expr(value))
            }
            _ => {
                let expr = self.parse_expr()?;
                let (is_assign, bin_op) = match self.peek() {
                    Some(Token::Assign) => (true, None),
                    Some(Token::PlusEq) => (true, Some(BinOp::Add)),
                    Some(Token::MinusEq) => (true, Some(BinOp::Sub)),
                    Some(Token::StarEq) => (true, Some(BinOp::Mul)),
                    Some(Token::SlashEq) => (true, Some(BinOp::Div)),
                    Some(Token::PercentEq) => (true, Some(BinOp::Mod)),
                    Some(Token::ShlEq) => (true, Some(BinOp::Shl)),
                    Some(Token::ShrEq) => (true, Some(BinOp::Shr)),
                    Some(Token::AndEq) => (true, Some(BinOp::BitAnd)),
                    Some(Token::PipeEq) => (true, Some(BinOp::BitOr)),
                    Some(Token::CaretEq) => (true, Some(BinOp::BitXor)),
                    // a **= b → a = a ** b（幂运算，右结合由 parse_power 保证）
                    Some(Token::StarStarEq) => (true, Some(BinOp::Pow)),
                    // a ||= b → a = a || b（短路由 Binary(LogicalOr) 保证）
                    Some(Token::OrOrEq) => (true, Some(BinOp::LogicalOr)),
                    // a &&= b → a = a && b
                    Some(Token::AndAndEq) => (true, Some(BinOp::LogicalAnd)),
                    _ => (false, None),
                };
                if is_assign {
                    self.advance();
                    let rhs = self.parse_expr()?;
                    let target = self.expr_to_assign_target(expr)?;
                    let mut stmts: Vec<Stmt> = Vec::new();
                    let assign = match bin_op {
                        None => Stmt::Assign { target, value: rhs },
                        Some(op) => {
                            let (prelude, assign) = self.desugar_compound_assign(target, op, rhs);
                            stmts = prelude;
                            assign
                        }
                    };
                    stmts.push(assign);
                    if stmts.len() == 1 {
                        return Ok(stmts.pop().unwrap());
                    }
                    return Ok(Stmt::Expr(Expr::Block(stmts, None)));
                }
                Ok(Stmt::Expr(expr))
            }
        }
    }

    /// 将赋值目标转回表达式（用于复合赋值的 RHS 展开）
    pub(crate) fn assign_target_to_expr(&self, target: &AssignTarget) -> Expr {
        match target {
            AssignTarget::Var(name) => Expr::Var(name.clone()),
            AssignTarget::Index { array, index } => Expr::Index {
                array: Box::new(Expr::Var(array.clone())),
                index: index.clone(),
            },
            AssignTarget::Field { object, field } => Expr::Field {
                object: Box::new(Expr::Var(object.clone())),
                field: field.clone(),
            },
            AssignTarget::FieldPath { base, fields } => {
                let mut expr = Expr::Var(base.clone());
                for f in fields {
                    expr = Expr::Field {
                        object: Box::new(expr),
                        field: f.clone(),
                    };
                }
                expr
            }
            AssignTarget::IndexPath {
                base,
                fields,
                index,
            } => {
                let mut expr = Expr::Var(base.clone());
                for f in fields {
                    expr = Expr::Field {
                        object: Box::new(expr),
                        field: f.clone(),
                    };
                }
                Expr::Index {
                    array: Box::new(expr),
                    index: index.clone(),
                }
            }
            AssignTarget::ExprIndex { expr, index } => Expr::Index {
                array: expr.clone(),
                index: index.clone(),
            },
            AssignTarget::ExprField { object, field } => Expr::Field {
                object: object.clone(),
                field: field.clone(),
            },
            AssignTarget::OptionalField { object, field } => Expr::OptionalChain {
                object: object.clone(),
                field: field.clone(),
                type_args: None,
            },
            AssignTarget::Slice { array, start, end } => Expr::SliceExpr {
                array: array.clone(),
                start: start.clone(),
                end: end.clone(),
            },
            AssignTarget::Tuple(targets) => {
                let elts = targets
                    .iter()
                    .map(|t| self.assign_target_to_expr(t))
                    .collect();
                Expr::Tuple(elts)
            }
            AssignTarget::SuperField { field } => Expr::SuperFieldAccess {
                field: field.clone(),
            },
        }
    }

    /// w143c：复合赋值脱糖——把左值中可能带副作用、需单次求值的子表达式
    /// （数组下标、复杂数组/接收者表达式）提升为临时 `let`，再展开成
    /// `<target> = <target 读> op rhs`。cjc 1.0.5 实测：`a[idx()] += rhs()` 中
    /// idx 只求值一次且在 RHS 之前；旧实现直接展开会重复求值 idx（探针 b143c_s01）。
    /// 可选链目标（OptionalField）保留原展开形态——CHIR 侧依赖同构识别
    /// （w128a `chain_compound_rhs` / w129c `optional_field_compound_rhs`）。
    /// 返回 (前缀语句, 赋值语句)；前缀为空表示无需临时变量。
    pub(crate) fn desugar_compound_assign(
        &mut self,
        target: AssignTarget,
        op: BinOp,
        rhs: Expr,
    ) -> (Vec<Stmt>, Stmt) {
        let mut prelude: Vec<Stmt> = Vec::new();
        let target = self.hoist_compound_target(target, &mut prelude);
        let left = self.assign_target_to_expr(&target);
        let value = Expr::Binary {
            op,
            left: Box::new(left),
            right: Box::new(rhs),
        };
        (prelude, Stmt::Assign { target, value })
    }

    /// 提升复合赋值左值中需单次求值的子表达式（见 `desugar_compound_assign`）。
    fn hoist_compound_target(
        &mut self,
        target: AssignTarget,
        prelude: &mut Vec<Stmt>,
    ) -> AssignTarget {
        match target {
            AssignTarget::Index { array, index } => {
                let index = self.hoist_compound_subexpr(index, "__eq_idx", prelude);
                AssignTarget::Index { array, index: Box::new(index) }
            }
            AssignTarget::IndexPath { base, fields, index } => {
                let index = self.hoist_compound_subexpr(index, "__eq_idx", prelude);
                AssignTarget::IndexPath { base, fields, index: Box::new(index) }
            }
            AssignTarget::ExprIndex { expr, index } => {
                let expr = self.hoist_compound_subexpr(expr, "__eq_arr", prelude);
                let index = self.hoist_compound_subexpr(index, "__eq_idx", prelude);
                AssignTarget::ExprIndex { expr: Box::new(expr), index: Box::new(index) }
            }
            // w144b/w145a：`getC().x op= v` / `d.getC().inner.x op= v` /
            // `d.get(idx).x op= v` / `arr[idx()].x op= v` 的接收者链，cjc 1.0.5
            // 实测只求值一次（探针 b144b_s01、b145a_s02/s10/q01/q10/q12，日志
            // `G` 而非 `GG`）。旧实现直接展开会把接收者求值两次（单层仅对调用
            // 形态提升，链式/下标形态未覆盖）。
            //
            // 提升策略：沿 Field 链向下找到**最深**的带副作用节点（调用 /
            // 构造 / 下标），只把它提升为临时 `let`，链上的纯字段访问保留。
            // 不能把整条链提升为临时值：中间 struct 字段（`C.inner: S2`）被
            // 拷贝后，`t.x = …` 会写到副本而非原对象（b145a_s03/q05 语义）。
            // 提升后若对象是「Var 根 + 纯字段链」，重建为 FieldPath 复用写路径
            // 可变性核验（中间 struct 字段不可变时能正确拒收，q05）；否则保持
            // ExprField（下标/可选链形态）。
            AssignTarget::ExprField { object, field } => {
                let object = self.hoist_compound_chain(object, "__eq_recv", prelude);
                if let Some((base, mut path)) = Self::as_field_chain(&object) {
                    path.push(field);
                    if path.len() == 1 {
                        AssignTarget::Field {
                            object: base,
                            field: path.into_iter().next().unwrap(),
                        }
                    } else {
                        AssignTarget::FieldPath { base, fields: path }
                    }
                } else {
                    AssignTarget::ExprField { object, field }
                }
            }
            other => other,
        }
    }

    /// w145a：沿 Field 链找到最深的带副作用节点（调用/构造/结构体字面量/
    /// 下标/函数值调用）并提升为临时 `let`，链上纯字段访问保持原位。
    /// 可选链（`?`）子树保持原样（`hoist_compound_subexpr` 内已有守卫），
    /// 以免改变 `?` 的词法上下文。
    fn hoist_compound_chain(
        &mut self,
        expr: Box<Expr>,
        prefix: &str,
        prelude: &mut Vec<Stmt>,
    ) -> Box<Expr> {
        match *expr {
            Expr::Field { object, field } => {
                let object = self.hoist_compound_chain(object, prefix, prelude);
                Box::new(Expr::Field { object, field })
            }
            e @ (Expr::Call { .. }
            | Expr::MethodCall { .. }
            | Expr::ConstructorCall { .. }
            | Expr::StructInit { .. }
            | Expr::Index { .. }
            | Expr::Invoke { .. }) => {
                Box::new(self.hoist_compound_subexpr(Box::new(e), prefix, prelude))
            }
            e => Box::new(e),
        }
    }

    /// 若 `expr` 是「变量 + 纯字段链」，返回 (根基变量名, 字段序列)。
    /// 供提升后的赋值目标重建为 `Field` / `FieldPath`。
    fn as_field_chain(expr: &Expr) -> Option<(String, Vec<String>)> {
        match expr {
            Expr::Var(name) => Some((name.clone(), Vec::new())),
            Expr::Field { object, field } => {
                let (base, mut path) = Self::as_field_chain(object)?;
                path.push(field.clone());
                Some((base, path))
            }
            _ => None,
        }
    }

    /// 字面量/变量无副作用，保持原样（常见 `a[0] += 1` 不增加临时变量）；
    /// 其余表达式提升为唯一命名的临时 `let` 并以该变量替换。
    fn hoist_compound_subexpr(
        &mut self,
        expr: Box<Expr>,
        prefix: &str,
        prelude: &mut Vec<Stmt>,
    ) -> Expr {
        if matches!(
            &*expr,
            Expr::Integer(_)
                | Expr::IntegerSuffixed(..)
                | Expr::IntegerOverflow(..)
                | Expr::Float(_)
                | Expr::Float32(_)
                | Expr::FloatSuffixed(..)
                | Expr::Bool(_)
                | Expr::Rune(_)
                | Expr::String(_)
        ) {
            return *expr;
        }
        // 含后缀 `?`（Expr::Try）/可选链的表达式不能移入普通 let 初始化：
        // 提前返回糖要求所在函数返回 Option/Result（4.13），提升会改变其
        // 词法上下文（conformance a13_01 的 `aq?[0] += 2` 回归）。
        let dbg = format!("{:?}", &*expr);
        if dbg.contains("Try(") || dbg.contains("OptionalChain") {
            return *expr;
        }
        self.compound_tmp_counter += 1;
        let name = format!("{}{}", prefix, self.compound_tmp_counter);
        prelude.push(Stmt::Let {
            pattern: Pattern::Binding(name.clone()),
            ty: None,
            value: *expr,
        });
        Expr::Var(name)
    }

    /// 将表达式转换为赋值目标
    pub(crate) fn expr_to_assign_target(&self, expr: Expr) -> Result<AssignTarget, ParseErrorAt> {
        match expr {
            Expr::Var(name) => Ok(AssignTarget::Var(name)),
            Expr::Index { array, index } => {
                let mut path = Vec::new();
                let mut current = *array;
                loop {
                    match current {
                        Expr::Var(name) => {
                            path.reverse();
                            if path.is_empty() {
                                return Ok(AssignTarget::Index { array: name, index });
                            }
                            return Ok(AssignTarget::IndexPath {
                                base: name,
                                fields: path,
                                index,
                            });
                        }
                        Expr::Field {
                            object: o,
                            field: f,
                        } => {
                            path.push(f);
                            current = *o;
                        }
                        _ => {
                            // 复杂表达式（如方法调用）作为数组
                            // 重建表达式路径
                            let mut expr = current;
                            for field in path.iter().rev() {
                                expr = Expr::Field {
                                    object: Box::new(expr),
                                    field: field.clone(),
                                };
                            }
                            return Ok(AssignTarget::ExprIndex {
                                expr: Box::new(expr),
                                index,
                            });
                        }
                    }
                }
            }
            Expr::Field { object, field } => {
                let mut path = vec![field];
                let mut current = *object;
                loop {
                    match current {
                        Expr::Var(name) => {
                            path.reverse();
                            return if path.len() == 1 {
                                Ok(AssignTarget::Field {
                                    object: name,
                                    field: path.into_iter().next().unwrap(),
                                })
                            } else {
                                Ok(AssignTarget::FieldPath {
                                    base: name,
                                    fields: path,
                                })
                            };
                        }
                        Expr::Field {
                            object: o,
                            field: f,
                        } => {
                            path.push(f);
                            current = *o;
                        }
                        _ => {
                            // 复杂对象（方法调用/索引/可选链等）：expr.field 赋值目标
                            let mut object = current;
                            for f in path[1..].iter().rev() {
                                object = Expr::Field {
                                    object: Box::new(object),
                                    field: f.clone(),
                                };
                            }
                            return Ok(AssignTarget::ExprField {
                                object: Box::new(object),
                                field: path[0].clone(),
                            });
                        }
                    }
                }
            }
            Expr::Tuple(elts) => {
                let mut targets = Vec::new();
                for e in elts {
                    targets.push(self.expr_to_assign_target(e)?);
                }
                Ok(AssignTarget::Tuple(targets))
            }
            Expr::Index { array, index } => {
                // 支持数组索引赋值: arr[i] = value 或 obj.field[i] = value
                match *array {
                    Expr::Var(name) => Ok(AssignTarget::Index {
                        array: name,
                        index,
                    }),
                    Expr::Field { object, field } => {
                        // obj.field[i] = value
                        let mut path = vec![field];
                        let mut current = *object;
                        loop {
                            match current {
                                Expr::Var(name) => {
                                    path.reverse();
                                    return Ok(AssignTarget::IndexPath {
                                        base: name,
                                        fields: path,
                                        index,
                                    });
                                }
                                Expr::Field {
                                    object: o,
                                    field: f,
                                } => {
                                    path.push(f);
                                    current = *o;
                                }
                                _ => {
                                    return self.bail(ParseError::UnexpectedToken(
                                        Token::Assign,
                                        "简单字段访问".to_string(),
                                    ))
                                }
                            }
                        }
                    }
                    other => {
                        // 复杂对象（可选链/方法调用等）索引：expr[i] = value
                        return Ok(AssignTarget::ExprIndex {
                            expr: Box::new(other),
                            index,
                        });
                    }
                }
            }
            Expr::SliceExpr { array, start, end } => Ok(AssignTarget::Slice {
                array,
                start,
                end,
            }),
            Expr::OptionalChain { object, field, .. } => {
                // 可选链赋值 a?.b = v：保留可选链形态，交由语义检查
                // 4.23(15)/4.13.4 判定（目标字段可变且基础为引用类型时才合法）。
                Ok(AssignTarget::OptionalField { object, field })
            }
            Expr::SuperFieldAccess { field } => {
                // super.field = value
                Ok(AssignTarget::SuperField { field })
            }
            _ => {
                return self.bail(ParseError::UnexpectedToken(
                    Token::Assign,
                    "可赋值的目标".to_string(),
                ))
            }
        }
    }

    /// 为类型生成默认值表达式
    /// 官方语义：进制前缀整数字面量（0x/0o/0b）不能初始化 Float 类型注解
    ///（十进制整数字面量可经字面量协调转换，a06_47 / 2.1.11 a11_02/03/04 负例）。
    /// AST 不保留进制信息，故在 token 层判定：初始化式首个 token 为
    /// `IntegerRadix` 且整体为裸整数表达式时拒绝。
    fn reject_radix_int_float_init(
        &self,
        ty: Option<&Type>,
        value_start: usize,
        value: &Expr,
    ) -> Result<(), ParseErrorAt> {
        if !matches!(
            ty,
            Some(Type::Float16) | Some(Type::Float32) | Some(Type::Float64)
        ) {
            return Ok(());
        }
        if matches!(self.tokens.get(value_start), Some((_, Token::IntegerRadix(_), _)))
            && matches!(value, Expr::Integer(_))
        {
            let at = (
                self.tokens.get(value_start).map(|t| t.0).unwrap_or(0),
                self.tokens.get(value_start).map(|t| t.2).unwrap_or(0),
            );
            return self.bail_at(
                ParseError::UnknownType(
                    "进制前缀（0x/0o/0b）整数字面量不能初始化 Float 类型注解".to_string(),
                ),
                at,
            );
        }
        Ok(())
    }

    fn default_value_for_type(&self, ty: &Type) -> Expr {
        // 合成的默认值包一层空语句 + 尾表达式 Block：语义透明（codegen/chir 把
        // 带尾值的 Block 编译为其尾值），但让 sema 能区分“无初始化式（合成默认
        // 值）”与“显式初始化为默认值”（如 `let x: Int32 = 0`），避免后者被
        // 误判为延迟赋值声明（is_default_value 只认 Block 包装形态）。
        let raw = match ty {
            Type::Int64 | Type::Int32 | Type::Int16 | Type::Int8 | Type::IntNative => {
                Expr::Integer(0)
            }
            Type::UInt64 | Type::UInt32 | Type::UInt16 | Type::UInt8 | Type::UIntNative => {
                Expr::Integer(0)
            }
            Type::Float64 => Expr::Float(0.0),
            Type::Float32 => Expr::Float32(0.0),
            Type::Bool => Expr::Bool(false),
            Type::String => Expr::String(String::new()),
            Type::Rune => Expr::Rune('\0'),
            _ => Expr::Integer(0), // 其他类型默认为0
        };
        Expr::Block(Vec::new(), Some(Box::new(raw)))
    }
}

/// 无括号宏调用输入缺失时的 cjc 风格「found」描述（14.2.2(1)(14)）。
fn found_token_desc(t: Option<&Token>) -> String {
    match t {
        Some(Token::Ident(s)) => format!("'{}'", s),
        Some(Token::BacktickStringLit(_)) => "identifier".to_string(),
        Some(Token::Integer(_))
        | Some(Token::IntegerRadix(_))
        | Some(Token::IntegerSuffixed(_))
        | Some(Token::Float(_))
        | Some(Token::Float32(_))
        | Some(Token::Float64Suffix(_))
        | Some(Token::StringLit(_))
        | Some(Token::MultiLineStringLit(_))
        | Some(Token::RawStringLit(_))
        | Some(Token::SingleQuoteStringLit(_))
        | Some(Token::HashRawStringLit(_))
        | Some(Token::CharLit(_)) => "literal".to_string(),
        Some(Token::RParen) => "'}'".to_string(),
        Some(Token::RBrace) => "'}'".to_string(),
        Some(Token::RBracket) => "']'".to_string(),
        Some(tok) => format!("{:?}", tok),
        None => "end of file".to_string(),
    }
}

#[cfg(test)]
mod stmt_tests {
    use crate::pipeline::parse_source;

    fn ok(src: &str) {
        if let Err(e) = parse_source(src) {
            panic!("parse failed: {}\nsource:\n{}", e, src);
        }
    }

    #[test]
    fn test_tuple_destructuring_assignment() {
        ok(r#"
class C {
    var x = 0
}
main() {
    var x = 0
    var y = 0
    var b = true
    var c = C()
    (x, c.x) = (3, 4)
    (x, b,) = (5, true,)
    (_, x) = (1, 2)
    (x, (b, y)) = (3, (true, 4))
}
"#);
    }

    #[test]
    fn test_tuple_let_patterns() {
        ok(r#"
enum Color {
    Red(Int64)
}
main() {
    let (x, y) = ("S", 1.0)
    let Red(a) = Red(22)
}
"#);
    }

    #[test]
    fn test_for_nested_variant_pattern() {
        ok(r#"
enum E { Foo(Int64) }
main() {
    var count = 0
    for ((Foo(x), _) in [(Foo(1), 'a')]) {
        count += x
    }
}
"#);
    }

    #[test]
    fn test_return_assignment_expression() {
        ok(r#"
class C {
    static func f() {
        var x = 1
        return x = 2
    }
}
main() {}
"#);
    }

    #[test]
    fn test_while_condition_call_with_empty_block() {
        // `while (cond()) {}` 中的 `{}` 是循环体，不能被当作尾随空闭包
        ok(r#"
class Q {
    func remove(): Option<Int64> { None }
}
main() {
    let q = Q()
    while (q.remove().isNone()) {}
}
"#);
    }

    #[test]
    fn test_newline_tuple_assignment_after_identifier() {
        // 上一行以标识符结尾时，下一行的元组赋值不能被吞成调用参数
        ok(r#"
func add5(x: Int64): Int64 { x + 5 }
main() {
    var x = 0
    var b = true
    var f = add5
    (x, b) = (1, true)
}
"#);
    }

    // ==== w9b: 语句分隔（同/异行）====

    #[test]
    fn test_w9b_adjacent_statements_same_line_rejected() {
        // 规范 4(1)：同一行内两个相邻表达式缺操作符/分隔符非法
        assert!(parse_source("main() { 1 2 }").is_err());
        assert!(parse_source("main() {\n    let a = 1\n    let b = 2 a b\n}").is_err());
        assert!(parse_source("func f1(): Int64 { 0 }\nfunc f2(): Int64 { 1 }\nmain() { f1() f2() }").is_err());
    }

    #[test]
    fn test_w9b_statements_separated_ok() {
        // 换行分隔合法
        ok("main() {\n    let a = 1\n    let b = 2\n    let c = a + b\n}");
        // 分号分隔合法
        ok("main() { let a = 1; let b = 2; let c = a + b }");
    }

    // ==== w34a: 两个相邻 Lambda 字面量（4(1)）====

    #[test]
    fn test_w34a_two_adjacent_lambdas_rejected() {
        // 4(1)：表达式不能由两个相邻 Lambda 字面量组成（conformance a01_145）
        assert!(parse_source(
            "main() { { a: Int64, b: Int64 => a + b } { a: Int64, b: Int64 => a - b } }"
        )
        .is_err());
        // 换行分隔则为两条独立的 Lambda 表达式语句，合法
        ok("main() {\n    { a: Int64, b: Int64 => a + b }\n    { a: Int64, b: Int64 => a - b }\n}");
    }

    #[test]
    fn test_w34a_super_call_trailing_lambda_ok() {
        // super(..) { λ } —— super 构造调用的尾随 Lambda 仍合法（5.3.3(10)）
        ok("open class O { O(f: (Int64) -> Int64) {} }\nclass C <: O { init() { super({ i => i }) } }\nmain() {}");
    }
}
