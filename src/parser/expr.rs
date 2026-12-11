//! 表达式解析：parse_expr、parse_primary、二元/一元/后缀、lambda、match、for 等。

use super::{ParseError, ParseErrorAt, Parser};
use crate::ast::*;
use crate::lexer::{StringOrInterpolated, StringPart, Token};

/// 把“标识符 + 可选显式类型实参、但未调用”的形态折叠为表达式节点。
///
/// - 无类型实参：折叠为 [`Expr::Var`]（普通函数/变量值引用）。
/// - 有类型实参：折叠为 [`Expr::GenericFunctionRef`]，保留类型实参，供语义分析
///   区分“泛型函数名带类型实参作为值”（合法，4.2(8)/(9)）与裸引用（非法），
///   并对类型实参做作用域校验。
fn fold_func_value_ref(name: String, type_args: Option<Vec<Type>>) -> Expr {
    match type_args {
        Some(ts) if !ts.is_empty() => Expr::GenericFunctionRef {
            name,
            type_args: ts,
        },
        _ => Expr::Var(name),
    }
}

/// 表达式是否为 `this`/`super` 构造值（`this` 落为 `Expr::Var("this")`）。
fn is_this_or_super_value(e: &Expr) -> bool {
    matches!(e, Expr::Var(n) if n == "this" || n == "super" || n == "self")
}

/// w120a：括号表达式折叠后，若内层是 λ 则标记 `parenthesized`。
///
/// cjc 1.0.5 把 `({ λ })(args)` 视为「非直接调用」：捕获可变变量的括号化 λ
/// 仍报 `lambda capturing mutable variables needs to be called directly`。
/// 裸形态 `{ λ }(args)` 则合法。parser 折叠括号时须保留该区别。
fn mark_paren_lambda(e: Expr) -> Expr {
    match e {
        Expr::Lambda {
            params,
            param_annotated,
            return_type,
            body,
            ..
        } => Expr::Lambda {
            params,
            param_annotated,
            return_type,
            body,
            parenthesized: true,
        },
        other => other,
    }
}

impl Parser {
    /// 将组合表达式 `a ~> b` 脱糖为单参闭包 `{ x => b(a(x)) }`
    fn desugar_composition(left: Expr, right: Expr) -> Expr {
        let arg = "__compose_arg".to_string();
        let inner = Expr::Invoke {
            callee: Box::new(left),
            args: vec![Expr::Var(arg.clone())],
            named_args: vec![],
        };
        let outer = Expr::Invoke {
            callee: Box::new(right),
            args: vec![inner],
            named_args: vec![],
        };
        Expr::Lambda {
            params: vec![(arg, Type::TypeParam("_".to_string()))],
            // 组合脱糖产生的形参类型已由脱糖器确定（占位类型形参），视为已注解。
            param_annotated: vec![true],
            return_type: None,
            body: Box::new(outer),
            parenthesized: false,
        }
    }

    /// 解析表达式（顶层为管道，再空值合并）
    pub(crate) fn parse_expr(&mut self) -> Result<Expr, ParseErrorAt> {
        // 进入一个新的完整表达式上下文（括号/实参/元素/λ 体等）时，解除移位右操作数
        // 的 `as` 抑制：只有“直接”作为移位右操作数的后缀 `as` 才让位给移位链。
        let saved_suppress = self.suppress_shift_as;
        self.suppress_shift_as = false;
        let result = self.parse_expr_inner();
        self.suppress_shift_as = saved_suppress;
        result
    }

    fn parse_expr_inner(&mut self) -> Result<Expr, ParseErrorAt> {
        let mut left = self.parse_pipeline()?;
        // 函数组合 a ~> b：脱糖为单参闭包 λx -> b(a(x))
        while self.check(&Token::Composition) {
            self.advance();
            let right = self.parse_pipeline()?;
            // 4.22.2(6)：组合运算符 `~>` 的两个操作数均不支持 init / super 构造。
            // `this` 在 AST 中落为 `Expr::Var("this")`；`super` 已在主表达式解析
            // 阶段因必须跟 `.`/`(` 而报错，此处一并兜底。
            if is_this_or_super_value(&left) || is_this_or_super_value(&right) {
                return self.bail(ParseError::Message(
                    "组合运算符 '~>' 的操作数不能是 this/super 构造（4.22.2(6)）".to_string(),
                ));
            }
            left = Self::desugar_composition(left, right);
        }
        // 通用范围表达式 a..b / a..=b（起点不限于整数字面量，如 `a..b`、`x..-1`）。
        // 整数字面量开头的范围已在 parse_primary 中处理；此处覆盖变量/复杂表达式起点。
        loop {
            let inclusive = if self.check(&Token::DotDot) {
                false
            } else if self.check(&Token::DotDotEq) {
                true
            } else {
                break;
            };
            self.advance();
            let end_start = self.pos;
            let end = if self.check(&Token::RBracket)
                || self.check(&Token::RParen)
                || self.check(&Token::Comma)
                || self.check(&Token::RBrace)
            {
                // 开放式范围 a..
                Box::new(Expr::Integer(i64::MAX))
            } else {
                Box::new(self.parse_pipeline()?)
            };
            let end_end = self.pos;
            let step = if self.check(&Token::Colon) {
                // cjc 区分性行为（1.0.5 实测）：步长语法 `a..b : s` 要求端点 b 的
                // 顶层不得是位逻辑/关系/相等/逻辑/空值合并运算符；若端点是整体括号
                // 组（如 `(x & y)`）则允许。此时冒号落在这里会报“found ':'”。
                if Self::range_step_end_rejects(&end)
                    && !self.span_is_whole_group(end_start, end_end)
                {
                    return self.bail(ParseError::Message(
                        "范围步长 `:` 不能紧跟位逻辑/关系/逻辑运算构成的端点表达式（4.19(3)）"
                            .to_string(),
                    ));
                }
                self.advance();
                Some(Box::new(self.parse_pipeline()?))
            } else {
                None
            };
            left = Expr::Range {
                start: Box::new(left),
                end,
                inclusive,
                step,
            };
        }
        Ok(left)
    }

    /// 范围步长端点表达式是否属于 cjc 拒绝的类别（顶层运算符为位逻辑/关系/
    /// 相等/逻辑/空值合并）。见 [`Self::span_is_whole_group`] 的括号豁免。
    fn range_step_end_rejects(e: &Expr) -> bool {
        match e {
            Expr::Binary { op, .. } => matches!(
                op,
                BinOp::Eq
                    | BinOp::NotEq
                    | BinOp::Lt
                    | BinOp::Gt
                    | BinOp::LtEq
                    | BinOp::GtEq
                    | BinOp::LogicalAnd
                    | BinOp::LogicalOr
                    | BinOp::BitAnd
                    | BinOp::BitOr
                    | BinOp::BitXor
                    | BinOp::NotIn
            ),
            Expr::IsType { .. } | Expr::Cast { .. } | Expr::NullCoalesce { .. } => true,
            _ => false,
        }
    }

    /// `tokens[start..end)` 是否恰好是一个整体括号组 `( ... )`。
    /// 整体括号会改变 cjc 对范围步长端点的判定（`(x & y)` 允许 `:step`，
    /// 裸 `x & y` 不允许）。pushback（`>>` 拆分）在场时保守返回 false。
    fn span_is_whole_group(&self, start: usize, end: usize) -> bool {
        if self.pushback.is_some() || end <= start + 1 || end > self.tokens.len() {
            return false;
        }
        if !matches!(self.tokens[start].1, Token::LParen) {
            return false;
        }
        let mut depth = 0isize;
        for (off, (_, tok, _)) in self.tokens[start..end].iter().enumerate() {
            match tok {
                Token::LParen | Token::LBracket | Token::LBrace => depth += 1,
                Token::RParen | Token::RBracket | Token::RBrace => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                // 括号组必须在最后一个 token 处闭合，才是“整体包裹”。
                return off == end - start - 1;
            }
        }
        false
    }

    /// 解析管道 (|>): left |> right 表示 right(left)
    pub(crate) fn parse_pipeline(&mut self) -> Result<Expr, ParseErrorAt> {
        let mut left = self.parse_null_coalesce()?;
        while matches!(self.peek(), Some(Token::Pipeline)) {
            self.advance();
            let right = self.parse_null_coalesce()?;
            left = Expr::Binary {
                op: BinOp::Pipeline,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    /// 解析空值合并 (??)
    ///
    /// 4.28(36)：`??` 为**右结合**运算符（`a ?? b ?? c` ≡ `a ?? (b ?? c)`）。
    /// 显式括号 `(a ?? b) ?? c` 才会形成左嵌套。
    pub(crate) fn parse_null_coalesce(&mut self) -> Result<Expr, ParseErrorAt> {
        let left = self.parse_logical_or()?;
        if matches!(self.peek(), Some(Token::QuestionQuestion)) {
            // w109c：cjc 1.0.5 不把「换行后的前导 `??`」并入上一表达式。`?` 不能作
            // 语句/表达式起点，换行后 `??` 由语句层在 `?` 处报 “expected expression or
            // declaration, found '?'”（实测：`let c = o` 换行 `?? 0` 被拒；括号内
            // `(o` 换行 `?? 0)` 亦报 unclosed delimiter）。此处不合并、把 `??` 留给
            // 上层终结该表达式，从而与 cjc 的换行判定一致（`a ??` 行尾换行右侧仍合法）。
            if self.newline_before_current() {
                return Ok(left);
            }
            self.advance();
            // 4.22：`??` 需要右操作数。若 `??` 之后换行、且下一 token 是控制转移
            // 表达式（`return`/`break`/`continue`），说明右操作数缺失；同一行内的
            // `x ?? return`（return 作为 Nothing 类型操作数）仍合法。
            if self.newline_before_current()
                && matches!(
                    self.peek(),
                    Some(Token::Return) | Some(Token::Break) | Some(Token::Continue)
                )
            {
                return self.bail(ParseError::UnexpectedToken(
                    Token::QuestionQuestion,
                    "`??` 缺少右操作数".to_string(),
                ));
            }
            // 右结合：右操作数继续按 `??` 层解析。
            let right = self.parse_null_coalesce()?;
            return Ok(Expr::NullCoalesce {
                option: Box::new(left),
                default: Box::new(right),
            });
        }
        Ok(left)
    }

    /// w239a：当前 token 为 `(` 的 if/while 条件中是否含顶层 `let` 模式项
    /// （如 `if (a && let Some(x) <- e)`，布尔项可位于 let 项之前/之后任意位置）。
    /// 官方源码：unittest/bench_executor.cj、reflect/type_info_cjnative.cj。
    pub(crate) fn paren_cond_has_let_pattern(&self) -> bool {
        if !self.check(&Token::LParen) {
            return false;
        }
        let mut depth = 0i32;
        for i in 0..self.tokens.len().saturating_sub(self.pos) {
            let Some(tok) = self.peek_at(i) else { break };
            match tok {
                Token::LParen | Token::LBracket | Token::LBrace => depth += 1,
                Token::RParen | Token::RBracket | Token::RBrace => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                Token::Let if depth == 1 => return true,
                _ => {}
            }
        }
        false
    }

    /// w239a：解析 if/while 的括号条件（当前 token 为 `(`），返回按 `&&`/`||`
    /// 连接的条件项：`let pat <- expr` 为模式项（`Some(pattern)`），其余为布尔
    /// 表达式项（`None`）。主体表达式统一按 `parse_bitwise_or` 解析（低于
    /// `&&`/`||` 优先级），以免把后续 `&& let` 当作二元表达式右操作数。
    pub(crate) fn parse_cond_terms(
        &mut self,
    ) -> Result<Vec<(crate::ast::BinOp, Option<crate::ast::Pattern>, Expr)>, ParseErrorAt> {
        self.expect(Token::LParen)?;
        let mut terms: Vec<(crate::ast::BinOp, Option<crate::ast::Pattern>, Expr)> = Vec::new();
        let mut push_term = |this: &mut Self,
                             op: crate::ast::BinOp,
                             terms: &mut Vec<(
            crate::ast::BinOp,
            Option<crate::ast::Pattern>,
            Expr,
        )>|
         -> Result<(), ParseErrorAt> {
            if this.check(&Token::Let) {
                this.advance();
                let p = this.parse_pattern()?;
                if !this.check(&Token::Assign) && !this.check(&Token::LeftArrow) {
                    return this.bail(ParseError::UnexpectedToken(
                        this.peek().cloned().unwrap_or(Token::Assign),
                        "`=` 或 `<-`".to_string(),
                    ));
                }
                this.advance();
                let e = this.parse_bitwise_or()?;
                terms.push((op, Some(p), e));
            } else {
                let e = this.parse_bitwise_or()?;
                terms.push((op, None, e));
            }
            Ok(())
        };
        push_term(self, crate::ast::BinOp::LogicalAnd, &mut terms)?;
        loop {
            let op = if self.check(&Token::AndAnd) {
                crate::ast::BinOp::LogicalAnd
            } else if self.check(&Token::OrOr) {
                crate::ast::BinOp::LogicalOr
            } else {
                break;
            };
            self.advance();
            push_term(self, op, &mut terms)?;
        }
        self.expect(Token::RParen)?;
        Ok(terms)
    }

    /// w214a：把 `if (let p <- e && let q <- f || guard)` 的条件项脱糖为嵌套
    /// `IfLet`/`If`。`&&` 结合更紧：同组按 `&&` 自左向右嵌套，失败落到本组的
    /// else（对于 `||` 即下一组，末组则为整体 else）；`||` 失败继续下一组，
    /// 成功则执行 then 分支。
    pub(crate) fn build_if_let_chain(
        terms: &[(crate::ast::BinOp, Option<crate::ast::Pattern>, Expr)],
        then_b: Box<Expr>,
        else_b: Option<Box<Expr>>,
    ) -> Expr {
        let mut groups: Vec<Vec<usize>> = vec![vec![0]];
        for i in 1..terms.len() {
            if matches!(terms[i].0, crate::ast::BinOp::LogicalOr) {
                groups.push(vec![i]);
            } else {
                groups.last_mut().unwrap().push(i);
            }
        }
        Self::build_if_let_or_groups(terms, &groups, then_b, else_b)
    }

    fn build_if_let_or_groups(
        terms: &[(crate::ast::BinOp, Option<crate::ast::Pattern>, Expr)],
        groups: &[Vec<usize>],
        then_b: Box<Expr>,
        else_b: Option<Box<Expr>>,
    ) -> Expr {
        if groups.len() == 1 {
            return Self::build_if_let_and_group(terms, &groups[0], then_b, else_b);
        }
        let rest =
            Self::build_if_let_or_groups(terms, &groups[1..], then_b.clone(), else_b.clone());
        Self::build_if_let_and_group(terms, &groups[0], then_b, Some(Box::new(rest)))
    }

    fn build_if_let_and_group(
        terms: &[(crate::ast::BinOp, Option<crate::ast::Pattern>, Expr)],
        idxs: &[usize],
        then_b: Box<Expr>,
        else_b: Option<Box<Expr>>,
    ) -> Expr {
        if idxs.is_empty() {
            return *then_b;
        }
        let (_, pat, subject) = &terms[idxs[0]];
        let rest =
            Self::build_if_let_and_group(terms, &idxs[1..], then_b, else_b.clone());
        match pat {
            Some(p) => Expr::IfLet {
                pattern: p.clone(),
                expr: Box::new(subject.clone()),
                then_branch: Box::new(rest),
                else_branch: else_b,
            },
            None => Expr::If {
                cond: Box::new(subject.clone()),
                then_branch: Box::new(rest),
                else_branch: else_b,
            },
        }
    }

    /// 解析逻辑或 (||)
    pub(crate) fn parse_logical_or(&mut self) -> Result<Expr, ParseErrorAt> {
        let mut left = self.parse_logical_and()?;
        while matches!(self.peek(), Some(Token::OrOr)) {
            self.advance();
            let right = self.parse_logical_and()?;
            left = Expr::Binary {
                op: BinOp::LogicalOr,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    /// 解析逻辑与 (&&)
    pub(crate) fn parse_logical_and(&mut self) -> Result<Expr, ParseErrorAt> {
        // w185a：Cangjie 优先级自低到高为 `&&` < `|` < `^` < `&` < `==/!=` <
        // `</<=/>/>=` < `is/as` < 移位（cjc 1.0.5 实测：`1<2 & 3` 得
        // `(1<2)&3`，`1==1 & 2` 得 `(1==1)&2`，`1 is Int64 < 2` 得
        // `(1 is Int64)<2`）。此前位运算/`is` 在比较之下、`&` 紧贴移位，
        // 使 `c<c&c` 解析为 `c<(c&c)`（运算符重载 a09 前置断言失败）。
        let mut left = self.parse_bitwise_or()?;
        while matches!(self.peek(), Some(Token::AndAnd)) {
            self.advance();
            let right = self.parse_bitwise_or()?;
            left = Expr::Binary {
                op: BinOp::LogicalAnd,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    /// 解析相等比较 (`==` / `!=`)。w185a：关系运算 (`<` `<=` `>` `>=`) 比
    /// 相等运算更紧（cjc 实测 `c==c<c` ≡ `c==(c<c)`、`1<2==true` 合法）。
    pub(crate) fn parse_comparison(&mut self) -> Result<Expr, ParseErrorAt> {
        let mut left = self.parse_relational()?;

        // P6: `!in` 运算符 — expr !in collection
        if self.check(&Token::Bang) {
            if matches!(self.peek_next(), Some(Token::In)) {
                self.advance(); // consume !
                self.advance(); // consume in
                let right = self.parse_relational()?;
                return Ok(Expr::Binary {
                    op: BinOp::NotIn,
                    left: Box::new(left),
                    right: Box::new(right),
                });
            }
        }

        while let Some(op) = match self.peek() {
            Some(Token::Eq) => Some(BinOp::Eq),
            Some(Token::NotEq) => Some(BinOp::NotEq),
            _ => None,
        } {
            self.advance();
            let right = self.parse_relational()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }

        Ok(left)
    }

    /// 解析关系比较 (`<` `<=` `>` `>=`)。w185a：比相等运算紧、比 `is/as` 松
    /// （`1 is Int64 < 2` ≡ `(1 is Int64) < 2`）。
    pub(crate) fn parse_relational(&mut self) -> Result<Expr, ParseErrorAt> {
        let mut left = self.parse_is_expr()?;
        while let Some(op) = match self.peek() {
            Some(Token::Lt) => {
                // 启发式区分泛型 Array<T> 与比较 a < b：
                // 仅当 < 后是类型关键字且紧跟 > 或 , 时才视为泛型实参列表。
                let next = self.peek_next();
                let is_type_keyword = matches!(
                    next,
                    Some(
                        Token::TypeInt64
                            | Token::TypeInt32
                            | Token::TypeFloat64
                            | Token::TypeFloat32
                            | Token::TypeBool
                            | Token::TypeString
                            | Token::TypeInt8
                            | Token::TypeInt16
                            | Token::TypeUInt8
                            | Token::TypeUInt16
                            | Token::TypeUInt32
                            | Token::TypeUInt64
                            | Token::TypeRune
                    )
                ) && matches!(self.peek_at(2), Some(Token::Gt | Token::Comma));
                let is_generic_ident = matches!(next, Some(Token::Ident(_)))
                    && matches!(self.peek_at(2), Some(Token::Gt | Token::Comma))
                    && self.has_generic_close();
                if is_type_keyword || is_generic_ident {
                    None
                } else {
                    Some(BinOp::Lt)
                }
            }
            Some(Token::Gt) => Some(BinOp::Gt),
            Some(Token::LtEq) => Some(BinOp::LtEq),
            Some(Token::GtEq) => Some(BinOp::GtEq),
            _ => None,
        } {
            self.advance();
            let right = self.parse_is_expr()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    /// 最近一个已消费 token 是否为右括号。用于区分 `(x as T) is U`（合法，括号
    /// 改变结合性）与 `x as T is U`（4.17(2) 非法）。
    fn prev_token_is_rparen(&self) -> bool {
        self.pos > 0
            && matches!(
                self.tokens.get(self.pos - 1).map(|t| &t.1),
                Some(Token::RParen)
            )
    }

    /// 解析 `is` 类型检查（w185a：优先级介于移位与关系运算之间——cjc 实测
    /// `1 << 2 is Int64` ≡ `(1<<2) is Int64`，`1 is Int64 < 2` ≡
    /// `(1 is Int64) < 2`）
    pub(crate) fn parse_is_expr(&mut self) -> Result<Expr, ParseErrorAt> {
        let mut left = self.parse_shift()?;
        while self.check(&Token::Is) {
            // 4.17(2)/4.28(25)：`is` 不满足结合性，`x is T is U` / `x as T is U` 非法；
            // 但括号可改变结合，`(x as T) is U`、`(x is T) is Bool` 合法。
            if matches!(left, Expr::Cast { .. } | Expr::IsType { .. })
                && !self.prev_token_is_rparen()
            {
                return self.bail(ParseError::UnexpectedToken(
                    Token::Is,
                    "'is' / 'as' 不满足结合性，不能链式使用".to_string(),
                ));
            }
            self.advance();
            let target_ty = self.parse_type()?;
            left = Expr::IsType {
                expr: Box::new(left),
                target_ty,
            };
        }
        Ok(left)
    }

    /// 解析按位或 |
    pub(crate) fn parse_bitwise_or(&mut self) -> Result<Expr, ParseErrorAt> {
        let mut left = self.parse_bitwise_xor()?;
        while matches!(self.peek(), Some(Token::Pipe)) {
            self.advance();
            let right = self.parse_bitwise_xor()?;
            left = Expr::Binary {
                op: BinOp::BitOr,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    /// 解析按位异或 ^
    pub(crate) fn parse_bitwise_xor(&mut self) -> Result<Expr, ParseErrorAt> {
        let mut left = self.parse_bitwise_and()?;
        while matches!(self.peek(), Some(Token::Caret)) {
            self.advance();
            let right = self.parse_bitwise_and()?;
            left = Expr::Binary {
                op: BinOp::BitXor,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    /// 解析按位与 &
    pub(crate) fn parse_bitwise_and(&mut self) -> Result<Expr, ParseErrorAt> {
        // w185a：`&` 优先级低于 `==/!=` 与关系运算（`1<2 & 3` ≡ `(1<2)&3`），
        // 高于 `^`/`|`。
        let mut left = self.parse_comparison()?;
        while matches!(self.peek(), Some(Token::And)) {
            self.advance();
            let right = self.parse_comparison()?;
            left = Expr::Binary {
                op: BinOp::BitAnd,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    /// 解析移位 << >> >>>
    pub(crate) fn parse_shift(&mut self) -> Result<Expr, ParseErrorAt> {
        let mut left = self.parse_additive()?;
        let mut saw_shift = false;
        while let Some(op) = match self.peek() {
            Some(Token::Shl) => Some(BinOp::Shl),
            Some(Token::Shr) => Some(BinOp::Shr),
            _ => None,
        } {
            self.advance();
            // 4.28：移位运算符优先级**高于** `as`。右操作数的后缀 `as` 不能被
            // 其 postfix 阶段吞掉（否则 `c << 4 as C` 会误解析为 `c << (4 as C)`）；
            // 置位抑制标志，让右操作数在 `as` 前停下，由移位链末尾统一附加。
            let saved = self.suppress_shift_as;
            self.suppress_shift_as = true;
            let right = self.parse_additive();
            self.suppress_shift_as = saved;
            let right = right?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
            saw_shift = true;
        }
        // 移位链之后若出现 `as`，作用于整个移位表达式（`<<` 优先于 `as`）。
        if saw_shift {
            while self.check(&Token::As) {
                // 与 postfix 中一致：`as` 不满足结合性，括号可改变结合。
                if matches!(left, Expr::Cast { .. } | Expr::IsType { .. })
                    && !self.prev_token_is_rparen()
                {
                    return self.bail(ParseError::UnexpectedToken(
                        Token::As,
                        "'as' / 'is' 不满足结合性，不能链式使用".to_string(),
                    ));
                }
                self.advance();
                let target_ty = self.parse_type()?;
                left = Expr::Cast {
                    expr: Box::new(left),
                    target_ty,
                };
            }
        }
        Ok(left)
    }

    /// 解析加减法表达式
    pub(crate) fn parse_additive(&mut self) -> Result<Expr, ParseErrorAt> {
        let mut left = self.parse_multiplicative()?;

        loop {
            let op = match self.peek() {
                Some(Token::Plus) => BinOp::Add,
                // w109c：cjc 1.0.5 不把「换行后的前导 `-`」并入上一表达式。`-` 可作
                // 一元负号（Cangjie 无一元 `+`），故换行后的 `-` 是**新**表达式/语句
                // 起点而非二元减法延续（实测：`let c = 3` 换行 `- 4` ⇒ c=3，`-4` 为
                // 独立未用表达式；官方正例 04_17_a02_01 `let expr = 1.0` 换行
                // `-(-expr) is UIntNative` 同理）。`+ * / % && || & | is as` 等无一元
                // 形式，换行后仍是延续（cjc 合并并给出 “possibly confusing line
                // terminator” 警告）。此前无条件合并 `-`，使 let 初始化式被下一行
                // `-…is…` 并入而生成为自引用的 Bool 绑定（w108c bool_merge_suspect 的根因）。
                Some(Token::Minus) => {
                    if self.newline_before_current() {
                        break;
                    }
                    BinOp::Sub
                }
                _ => break,
            };
            self.advance();
            let right = self.parse_multiplicative()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }

        Ok(left)
    }

    /// 解析乘除法表达式
    pub(crate) fn parse_multiplicative(&mut self) -> Result<Expr, ParseErrorAt> {
        let mut left = self.parse_power()?;

        while let Some(op) = match self.peek() {
            Some(Token::Star) => Some(BinOp::Mul),
            Some(Token::Slash) => Some(BinOp::Div),
            Some(Token::Percent) => Some(BinOp::Mod),
            _ => None,
        } {
            self.advance();
            let right = self.parse_power()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }

        Ok(left)
    }

    /// 解析幂运算 (**)，右结合
    pub(crate) fn parse_power(&mut self) -> Result<Expr, ParseErrorAt> {
        let mut left = self.parse_unary()?;
        if matches!(self.peek(), Some(Token::StarStar)) {
            self.advance();
            let right = self.parse_power()?;
            left = Expr::Binary {
                op: BinOp::Pow,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    /// 解析一元表达式 (!, -)
    pub(crate) fn parse_unary(&mut self) -> Result<Expr, ParseErrorAt> {        if matches!(self.peek(), Some(Token::Bang)) {
            self.advance();
            // 1.2(8)：一元运算符与其操作数之间不能用换行分隔。
            if self.newline_before_current() {
                return self.bail(ParseError::UnexpectedToken(
                    Token::Bang,
                    "一元运算符 '!' 与其操作数之间不能用换行分隔（1.2(8)）".to_string(),
                ));
            }
            let expr = self.parse_unary()?;
            return Ok(Expr::Unary {
                op: UnaryOp::Not,
                expr: Box::new(expr),
            });
        }
        if matches!(self.peek(), Some(Token::Minus)) {
            self.advance();
            // 1.2(8)：一元运算符与其操作数之间不能用换行分隔。
            if self.newline_before_current() {
                return self.bail(ParseError::UnexpectedToken(
                    Token::Minus,
                    "一元运算符 '-' 与其操作数之间不能用换行分隔（1.2(8)）".to_string(),
                ));
            }
            let expr = self.parse_unary()?;
            // `-a..b`：负号作用于范围起点而非整个范围
            if let Expr::Range {
                start,
                end,
                inclusive,
                step,
            } = expr
            {
                return Ok(Expr::Range {
                    start: Box::new(Expr::Unary {
                        op: UnaryOp::Neg,
                        expr: start,
                    }),
                    end,
                    inclusive,
                    step,
                });
            }
            return Ok(Expr::Unary {
                op: UnaryOp::Neg,
                expr: Box::new(expr),
            });
        }
        if matches!(self.peek(), Some(Token::Tilde)) {
            self.advance();
            // 1.2(8)：一元运算符与其操作数之间不能用换行分隔。
            if self.newline_before_current() {
                return self.bail(ParseError::UnexpectedToken(
                    Token::Tilde,
                    "一元运算符 '~' 与其操作数之间不能用换行分隔（1.2(8)）".to_string(),
                ));
            }
            let expr = self.parse_unary()?;
            return Ok(Expr::Unary {
                op: UnaryOp::BitNot,
                expr: Box::new(expr),
            });
        }
        // 前缀自增/自减
        if matches!(self.peek(), Some(Token::Incr)) {
            self.advance();
            // 1.2(8)：一元运算符与其操作数之间不能用换行分隔。
            if self.newline_before_current() {
                return self.bail(ParseError::UnexpectedToken(
                    Token::Incr,
                    "一元运算符 '++' 与其操作数之间不能用换行分隔（1.2(8)）".to_string(),
                ));
            }
            let expr = self.parse_unary()?;
            if !Self::is_incr_decr_target(&expr) {
                return self.bail(ParseError::UnexpectedToken(
                    Token::Incr,
                    "'++' 只能作用于后缀表达式形式的左值（4.14(3)）".to_string(),
                ));
            }
            return Ok(Expr::PrefixIncr(Box::new(expr)));
        }
        if matches!(self.peek(), Some(Token::Decr)) {
            self.advance();
            // 1.2(8)：一元运算符与其操作数之间不能用换行分隔。
            if self.newline_before_current() {
                return self.bail(ParseError::UnexpectedToken(
                    Token::Decr,
                    "一元运算符 '--' 与其操作数之间不能用换行分隔（1.2(8)）".to_string(),
                ));
            }
            let expr = self.parse_unary()?;
            if !Self::is_incr_decr_target(&expr) {
                return self.bail(ParseError::UnexpectedToken(
                    Token::Decr,
                    "'--' 只能作用于后缀表达式形式的左值（4.14(4)）".to_string(),
                ));
            }
            return Ok(Expr::PrefixDecr(Box::new(expr)));
        }
        self.parse_postfix()
    }

    /// `++` / `--` 只能作用于后缀表达式形式左值：
    /// 变量、字段访问、下标访问、元组索引、可选链字段、super 字段（4.14(3)/(4)）。
    fn is_incr_decr_target(e: &Expr) -> bool {
        matches!(
            e,
            Expr::Var(_)
                | Expr::Field { .. }
                | Expr::Index { .. }
                | Expr::TupleIndex { .. }
                | Expr::OptionalChain { .. }
                | Expr::SuperFieldAccess { .. }
                // 转换调用 / as 转换：交由语义检查给出“自增/自减只能作用于整数变量”诊断。
                | Expr::Call { .. }
                | Expr::ConstructorCall { .. }
                | Expr::Cast { .. }
        )
    }

    /// 表达式内（不跨越嵌套 lambda）是否出现 break/continue。
    /// 用于决定 `{ => body }()` 是否可直接内联：含控制转移时保留 λ 结构。
    fn expr_has_break_continue(e: &Expr) -> bool {
        match e {
            Expr::Break | Expr::Continue => true,
            Expr::Lambda { .. } => false,
            Expr::Block(stmts, tail) => {
                Self::stmts_have_break_continue(stmts)
                    || tail
                        .as_deref()
                        .map_or(false, |t| Self::expr_has_break_continue(t))
            }
            Expr::If {
                cond,
                then_branch,
                else_branch,
            } => {
                Self::expr_has_break_continue(cond)
                    || Self::expr_has_break_continue(then_branch)
                    || else_branch
                        .as_deref()
                        .map_or(false, |e| Self::expr_has_break_continue(e))
            }
            Expr::IfLet {
                expr,
                then_branch,
                else_branch,
                ..
            } => {
                Self::expr_has_break_continue(expr)
                    || Self::expr_has_break_continue(then_branch)
                    || else_branch
                        .as_deref()
                        .map_or(false, |e| Self::expr_has_break_continue(e))
            }
            Expr::Match { expr, arms } => {
                Self::expr_has_break_continue(expr)
                    || arms
                        .iter()
                        .any(|a| Self::expr_has_break_continue(&a.body))
            }
            Expr::TryBlock {
                body,
                catch_body,
                finally_body,
                ..
            } => {
                Self::stmts_have_break_continue(body)
                    || Self::stmts_have_break_continue(catch_body)
                    || finally_body
                        .as_ref()
                        .map_or(false, |f| Self::stmts_have_break_continue(f))
            }
            _ => false,
        }
    }

    /// w195a：表达式内（不跨越嵌套 lambda/局部函数）是否出现 `return`。
    /// 用于决定 `{ => body }()` 是否可安全内联：`return` 在 λ 内返回 λ 调用结果，
    /// 内联到外层函数会改变语义并生成非法 wasm。
    fn expr_has_return(e: &Expr) -> bool {
        match e {
            Expr::Return(_) => true,
            Expr::Lambda { .. } => false,
            Expr::Block(stmts, tail) => {
                Self::stmts_have_return(stmts)
                    || tail.as_deref().map_or(false, |t| Self::expr_has_return(t))
            }
            Expr::If { cond, then_branch, else_branch } => {
                Self::expr_has_return(cond)
                    || Self::expr_has_return(then_branch)
                    || else_branch.as_deref().map_or(false, |e| Self::expr_has_return(e))
            }
            Expr::IfLet { expr, then_branch, else_branch, .. } => {
                Self::expr_has_return(expr)
                    || Self::expr_has_return(then_branch)
                    || else_branch.as_deref().map_or(false, |e| Self::expr_has_return(e))
            }
            Expr::Match { expr, arms } => {
                Self::expr_has_return(expr)
                    || arms.iter().any(|a| {
                        a.guard.as_ref().map_or(false, |g| Self::expr_has_return(g))
                            || Self::expr_has_return(&a.body)
                    })
            }
            Expr::TryBlock { body, catch_body, catch_clauses, finally_body, .. } => {
                Self::stmts_have_return(body)
                    || (!catch_clauses.is_empty()
                        && catch_clauses.iter().any(|c| Self::stmts_have_return(&c.body)))
                    || Self::stmts_have_return(catch_body)
                    || finally_body.as_ref().map_or(false, |f| Self::stmts_have_return(f))
            }
            Expr::Call { args, named_args, .. }
            | Expr::ConstructorCall { args, named_args, .. }
            | Expr::SuperCall { args, named_args, .. } => {
                args.iter().any(Self::expr_has_return)
                    || named_args.iter().any(|(_, e)| Self::expr_has_return(e))
            }
            Expr::MethodCall { object, args, named_args, .. } => {
                Self::expr_has_return(object)
                    || args.iter().any(Self::expr_has_return)
                    || named_args.iter().any(|(_, e)| Self::expr_has_return(e))
            }
            Expr::Invoke { callee, args, named_args } => {
                Self::expr_has_return(callee)
                    || args.iter().any(Self::expr_has_return)
                    || named_args.iter().any(|(_, e)| Self::expr_has_return(e))
            }
            Expr::Binary { left, right, .. } => {
                Self::expr_has_return(left) || Self::expr_has_return(right)
            }
            Expr::Unary { expr, .. }
            | Expr::Cast { expr, .. }
            | Expr::Inout(expr)
            | Expr::Some(expr)
            | Expr::Ok(expr)
            | Expr::Err(expr)
            | Expr::Throw(expr)
            | Expr::Try(expr)
            | Expr::PostfixIncr(expr)
            | Expr::PostfixDecr(expr)
            | Expr::PrefixIncr(expr)
            | Expr::PrefixDecr(expr) => Self::expr_has_return(expr),
            Expr::Field { object, .. }
            | Expr::TupleIndex { object, .. }
            | Expr::OptionalChain { object, .. } => Self::expr_has_return(object),
            Expr::Array(elems) | Expr::Tuple(elems) => elems.iter().any(Self::expr_has_return),
            Expr::Index { array, index } => {
                Self::expr_has_return(array) || Self::expr_has_return(index)
            }
            Expr::NullCoalesce { option, default } => {
                Self::expr_has_return(option) || Self::expr_has_return(default)
            }
            _ => false,
        }
    }

    /// w195a：语句块内（不跨越嵌套 lambda/局部函数）是否出现 `return`。
    fn stmts_have_return(stmts: &[Stmt]) -> bool {
        for s in stmts {
            let hit = match s {
                Stmt::Return(_) => true,
                Stmt::Let { value, .. } | Stmt::Var { value, .. } | Stmt::Const { value, .. } => {
                    Self::expr_has_return(value)
                }
                Stmt::Assign { value, .. } => Self::expr_has_return(value),
                Stmt::Expr(e) => Self::expr_has_return(e),
                Stmt::While { cond, body } => {
                    Self::expr_has_return(cond) || Self::stmts_have_return(body)
                }
                Stmt::DoWhile { body, cond } => {
                    Self::stmts_have_return(body) || Self::expr_has_return(cond)
                }
                Stmt::For { iterable, body, .. } => {
                    Self::expr_has_return(iterable) || Self::stmts_have_return(body)
                }
                Stmt::Loop { body } => Self::stmts_have_return(body),
                Stmt::UnsafeBlock { body } => Self::stmts_have_return(body),
                Stmt::LocalFunc(_) => false,
                _ => false,
            };
            if hit {
                return true;
            }
        }
        false
    }

    /// 语句块内（不跨越嵌套 lambda/局部函数）是否出现 break/continue。
    fn stmts_have_break_continue(stmts: &[Stmt]) -> bool {
        for s in stmts {
            let hit = match s {
                Stmt::Break | Stmt::Continue => true,
                Stmt::Let { value, .. } | Stmt::Var { value, .. } | Stmt::Const { value, .. } => {
                    Self::expr_has_break_continue(value)
                }
                Stmt::Assign { value, .. } => Self::expr_has_break_continue(value),
                Stmt::Expr(e) => Self::expr_has_break_continue(e),
                Stmt::Return(v) => v
                    .as_ref()
                    .map_or(false, |e| Self::expr_has_break_continue(e)),
                Stmt::While { cond, body } => {
                    Self::expr_has_break_continue(cond) || Self::stmts_have_break_continue(body)
                }
                Stmt::WhileLet { expr, body, .. } => {
                    Self::expr_has_break_continue(expr) || Self::stmts_have_break_continue(body)
                }
                Stmt::DoWhile { body, cond } => {
                    Self::stmts_have_break_continue(body) || Self::expr_has_break_continue(cond)
                }
                Stmt::For {
                    iterable, body, ..
                } => {
                    Self::expr_has_break_continue(iterable)
                        || Self::stmts_have_break_continue(body)
                }
                Stmt::Loop { body } => Self::stmts_have_break_continue(body),
                Stmt::UnsafeBlock { body } => Self::stmts_have_break_continue(body),
                Stmt::Assert { left, right, .. } | Stmt::Expect { left, right, .. } => {
                    Self::expr_has_break_continue(left) || Self::expr_has_break_continue(right)
                }
                Stmt::LocalFunc(_) => false,
            };
            if hit {
                return true;
            }
        }
        false
    }

    /// 解析后缀表达式 (数组访问, 字段访问, 方法调用)
    pub(crate) fn parse_postfix(&mut self) -> Result<Expr, ParseErrorAt> {
        let expr = self.parse_primary()?;
        self.parse_postfix_from_expr(expr)
    }

    /// 从已解析的 base 表达式继续解析后缀操作 (.method()、[idx] 等)
    pub(crate) fn parse_postfix_from_expr(&mut self, mut expr: Expr) -> Result<Expr, ParseErrorAt> {
        loop {
            // 作为移位右操作数时，后缀 `as` 的优先级低于移位（4.28），在此停下，
            // 交由 parse_shift 在移位链末尾统一附加。
            if self.suppress_shift_as && matches!(self.peek(), Some(Token::As)) {
                break;
            }
            match self.peek() {
                // 立即调用表达式，如零参 lambda `{ => expr }()`：
                // 无捕获、无参数的 lambda 直接求值其主体（语义等价于立即调用）。
                Some(Token::LParen) => {
                    if let Expr::Lambda {
                        params,
                        body,
                        parenthesized,
                        ..
                    } = &expr
                    {
                        if params.is_empty() {
                            self.advance(); // consume (
                            let (args, named_args) = self.parse_args()?;
                            self.expect(Token::RParen)?;
                            if args.is_empty() && named_args.is_empty() {
                                // 4.5.4(6)/4.7(6)：循环不得跨越 lambda 边界。
                                // 若 lambda 体内出现 break/continue，保留 λ 调用结构，
                                // 由语义检查判定其不在同一函数的循环体内。
                                // w120a：括号化的 λ（`({ λ })()`）cjc 视为非直接调用，
                                // 捕获可变变量须拒收，故保留 Invoke 结构交给 sema；
                                // 仅裸 λ 直接调用才内联主体。
                                // w195a：λ 体内含 `return` 时不得内联——`return` 在
                                // λ 语义下返回 λ 调用结果，内联后会变成从外层函数返回
                                // （`{=> return 7}() / 2` 会被解析成外层 return，生成
                                // 非法 wasm）。保留 λ 调用结构由调用点求值。
                                if !*parenthesized
                                    && !Self::expr_has_break_continue(body)
                                    && !Self::expr_has_return(body)
                                {
                                    expr = (**body).clone();
                                } else {
                                    expr = Expr::Invoke {
                                        callee: Box::new(expr),
                                        args,
                                        named_args,
                                    };
                                }
                                continue;
                            }
                        }
                    }
                    // 函数值调用：任意表达式后跟 (args)，如 arr[0](x)、{x => x}(1)
                    if !self.newline_before_current() {
                        self.advance();
                        let (args, named_args) = self.parse_args()?;
                        self.expect(Token::RParen)?;
                        expr = Expr::Invoke {
                            callee: Box::new(expr),
                            args,
                            named_args,
                        };
                        continue;
                    }
                    break;
                }
                Some(Token::LBracket) => {
                    // 跨行的 `[` 视为新语句（数组字面量），而不是上一行表达式的索引，
                    // 例如连续两行数组字面量 `[1, 2]\n[3, 4]`。
                    if self.newline_before_current() {
                        break;
                    }
                    self.advance();
                    // 支持 arr[..end] 语法（从开头到 end）
                    if self.check(&Token::DotDot) || self.check(&Token::DotDotEq) {
                        let is_inclusive = self.check(&Token::DotDotEq);
                        self.advance(); // consume .. or ..=
                                        // 支持 arr[..] 语法（整个数组）
                        let end = if self.check(&Token::RBracket) {
                            // 4.19：`..=`（含端）后必须有上界表达式；`..`（不含端）
                            // 允许省略表示到末尾。
                            if is_inclusive {
                                return self.bail(ParseError::UnexpectedToken(
                                    Token::DotDotEq,
                                    "`..=` 缺少上界表达式".to_string(),
                                ));
                            }
                            Expr::Integer(i64::MAX)
                        } else {
                            let e = self.parse_expr()?;
                            // w54b：SliceExpr 不含 inclusive 字段，含端上界改写为 end+1。
                            // 非 Int64 后缀字面量 / 嵌套 Range（`..=2..=3` 非结合）
                            // 保持原样，交由 sema 报错。
                            let leave_as_is = matches!(&e, Expr::IntegerSuffixed(_, s) if *s != IntSuffix::I64)
                                || matches!(&e, Expr::Range { .. });
                            if is_inclusive && !leave_as_is {
                                Expr::Binary {
                                    op: BinOp::Add,
                                    left: Box::new(e),
                                    right: Box::new(Expr::Integer(1)),
                                }
                            } else {
                                e
                            }
                        };
                        self.expect(Token::RBracket)?;
                        expr = Expr::SliceExpr {
                            array: Box::new(expr),
                            start: Box::new(Expr::Integer(0)),
                            end: Box::new(end),
                        };
                    } else {
                        let first = self.parse_expr()?;
                        // `a[a.size-2..a.size]`：起始表达式中的整数字面量范围
                        // （`2..a.size`）被 parse_primary 提前结合，按范围最低
                        // 优先级还原为 `(a.size-2)..a.size`。
                        let first = Self::lift_trailing_literal_range(first);
                        // 多参数下标（自定义 operator[]）：op[a, b, c]
                        if self.check(&Token::Comma) {
                            let mut elems = vec![first];
                            while self.check(&Token::Comma) {
                                self.advance();
                                // 容错尾随逗号
                                if self.check(&Token::RBracket) {
                                    break;
                                }
                                elems.push(self.parse_expr()?);
                            }
                            self.expect(Token::RBracket)?;
                            expr = Expr::Index {
                                array: Box::new(expr),
                                index: Box::new(Expr::Tuple(elems)),
                            };
                        } else if let Expr::Range {
                            start,
                            end,
                            inclusive,
                            step,
                        } = first
                        {
                            self.expect(Token::RBracket)?;
                            // w123c：切片步长必须为 1（cjc `Illegal step N, step
                            // should be 1.`，2.1.8.2(1)）。常量步长 1 合法，按普通
                            // 切片处理（此前一律落入 Index(Range) 发射 trap，使
                            // `a[1..3:1]` 误 trap）；其余步长在检查模式下保留
                            // Range 形态，由 CHIR 降低发射 trap（对齐运行期异常）。
                            let step_needs_runtime_check = step.as_deref().is_some_and(|s| {
                                !matches!(s, Expr::Integer(1) | Expr::IntegerSuffixed(1, _))
                            });
                            if crate::checked_mode() && step_needs_runtime_check {
                                expr = Expr::Index {
                                    array: Box::new(expr),
                                    index: Box::new(Expr::Range {
                                        start,
                                        end,
                                        inclusive,
                                        step,
                                    }),
                                };
                            } else {
                                // w54b：SliceExpr 不含 inclusive 字段，含端上界改写为 end+1。
                                // 非 Int64 后缀字面量 / 嵌套 Range 保持原样，交由 sema 报错。
                                let leave_as_is = matches!(end.as_ref(), Expr::IntegerSuffixed(_, s) if *s != IntSuffix::I64)
                                    || matches!(end.as_ref(), Expr::Range { .. });
                                let end = if inclusive && !leave_as_is {
                                    Box::new(Expr::Binary {
                                        op: BinOp::Add,
                                        left: end,
                                        right: Box::new(Expr::Integer(1)),
                                    })
                                } else {
                                    end
                                };
                                expr = Expr::SliceExpr {
                                    array: Box::new(expr),
                                    start,
                                    end,
                                };
                            }
                        } else if self.check(&Token::DotDot) || self.check(&Token::DotDotEq) {
                            self.advance(); // consume .. or ..=
                                            // 支持 arr[start..] 语法（从 start 到结尾）
                            let end = if self.check(&Token::RBracket) {
                                // arr[start..] - 到数组末尾
                                Expr::Integer(i64::MAX) // 使用最大值表示到末尾
                            } else {
                                self.parse_expr()?
                            };
                            self.expect(Token::RBracket)?;
                            expr = Expr::SliceExpr {
                                array: Box::new(expr),
                                start: Box::new(first),
                                end: Box::new(end),
                            };
                        } else {
                            // 多索引支持：c[i, j]（索引运算符重载可接受多个参数）
                            let index = if self.check(&Token::Comma) {
                                let mut elts = vec![first];
                                while self.check(&Token::Comma) {
                                    self.advance();
                                    if self.check(&Token::RBracket) {
                                        break;
                                    }
                                    elts.push(self.parse_expr()?);
                                }
                                Expr::Tuple(elts)
                            } else {
                                first
                            };
                            self.expect(Token::RBracket)?;
                            expr = Expr::Index {
                                array: Box::new(expr),
                                index: Box::new(index),
                            };
                        }
                    }
                }
                // P6: 可选链 obj?.field / obj?.method()
                Some(Token::Question) if matches!(self.peek_next(), Some(Token::Dot)) => {
                    self.advance(); // consume ?
                    self.advance(); // consume .
                    let field = match self.advance_ident() {
                        Some(n) => n,
                        None => {
                            let tok = self.advance().unwrap_or(Token::Semicolon);
                            return self
                                .bail(ParseError::UnexpectedToken(tok, "字段名".to_string()));
                        }
                    };
                    if self.check(&Token::LParen) {
                        // obj?.method(args) — 可选链方法调用（简化为 MethodCall）
                        self.advance();
                        let (args, named_args) = self.parse_args()?;
                        self.expect(Token::RParen)?;
                        expr = Expr::MethodCall {
                            object: Box::new(expr),
                            method: field,
                            args,
                            named_args,
                            type_args: None,
                            optional: true,
                        };
                    } else if self.check(&Token::Lt) {
                        // obj?.method<T> — 可选链方法带显式类型实参
                        let type_args = self.parse_opt_type_args()?;
                        if self.check(&Token::LParen) {
                            self.advance();
                            let (args, named_args) = self.parse_args()?;
                            self.expect(Token::RParen)?;
                            expr = Expr::MethodCall {
                                object: Box::new(expr),
                                method: field,
                                args,
                                named_args,
                                type_args,
                                optional: true,
                            };
                        } else {
                            expr = Expr::OptionalChain {
                                object: Box::new(expr),
                                field,
                                type_args,
                            };
                        }
                    } else {
                        expr = Expr::OptionalChain {
                            object: Box::new(expr),
                            field,
                            type_args: None,
                        };
                    }
                }
                Some(Token::Dot) => {
                    // 字段访问、方法调用或元组索引
                    self.advance();
                    // 检查是否为元组索引 (.0, .1, ...)
                    if let Some(Token::Integer(n)) = self.peek() {
                        let idx = *n as u32;
                        self.advance();
                        // w126a：源码写法 `tuple.N` 由 sema 拒收（cjc 解析期报错）；
                        // from_source 仅标记显式写法，解构展开的下标为 false。
                        expr = Expr::TupleIndex {
                            object: Box::new(expr),
                            index: idx,
                            from_source: true,
                        };
                        continue;
                    }
                    let name = match self.advance() {
                        Some(Token::Ident(name)) => name,
                        // w88a（D3）：成员名允许上下文关键字（cjc 1.0.5 实测
                        // `c.open` / `c.sealed()` 合法）。
                        Some(Token::Open) => "open".to_string(),
                        Some(Token::Sealed) => "sealed".to_string(),
                        Some(Token::Abstract) => "abstract".to_string(),
                        Some(Token::Override) => "override".to_string(),
                        Some(Token::Private) => "private".to_string(),
                        Some(Token::Protected) => "protected".to_string(),
                        Some(Token::Public) => "public".to_string(),
                        Some(Token::Redef) => "redef".to_string(),
                        Some(Token::None) => "None".to_string(),
                        Some(Token::Some) => "Some".to_string(),
                        Some(Token::Ok) => "Ok".to_string(),
                        Some(Token::Err) => "Err".to_string(),
                        Some(tok) => {
                            return self
                                .bail(ParseError::UnexpectedToken(tok, "字段名".to_string()))
                        }
                        None => return self.bail(ParseError::UnexpectedEof),
                    };

                    // 检查是否是方法调用（跨行的 ( 不视为方法调用，避免 Int8.Max\n(a,b) 误解析）
                    if self.check(&Token::LParen) && !self.newline_before_current() {
                        // 方法调用 obj.method(args)
                        self.advance();
                        let (args, named_args) = self.parse_args()?;
                        self.expect(Token::RParen)?;
                        expr = Expr::MethodCall {
                            object: Box::new(expr),
                            method: name,
                            args,
                            named_args,
                            type_args: None,
                            optional: false,
                        };
                    } else if self.check(&Token::Lt) && self.looks_like_generic_method_call() {
                        // w114a：枚举构造器后不能带泛型实参（`E.Day<String, Bool>(...)`，
                        // 2.1.11.2(13)：type arguments cannot appear after 'Day' when
                        // enum type 'E' is given）。该形态在 w114a 前整体退化为比较链
                        // 而偶然报语法错误；嵌套泛型调用解析会把它当普通泛型方法调用
                        // 接受，这里显式拒绝。
                        let enum_owner = match &expr {
                            Expr::Var(n) if self.enum_names.contains(n.as_str()) => {
                                Some(n.clone())
                            }
                            Expr::Call { name: owner, args, .. }
                                if args.is_empty()
                                    && self.enum_names.contains(owner.as_str()) =>
                            {
                                Some(owner.clone())
                            }
                            _ => None,
                        };
                        if let Some(owner) = enum_owner {
                            if self
                                .enum_variants
                                .get(&owner)
                                .map_or(false, |s| s.contains(&name))
                            {
                                return self.bail(ParseError::UnexpectedToken(
                                    Token::Lt,
                                    "枚举类型已给出时，构造器后不能再写类型实参（2.1.11.2(13)）"
                                        .to_string(),
                                ));
                            }
                        }
                        // 泛型方法调用 obj.method<T>(args)
                        // 只有当 < 后面看起来像类型参数时才解析
                        self.advance();
                        let mut types = vec![self.parse_type()?];
                        while self.check(&Token::Comma) {
                            self.advance();
                            types.push(self.parse_type()?);
                        }
                        self.expect(Token::Gt)?;

                        // 泛型参数后面必须跟 ( 或尾随闭包 { ... }
                        if self.check(&Token::LParen) {
                            self.advance();
                            let (args, named_args) = self.parse_args()?;
                            self.expect(Token::RParen)?;
                            expr = Expr::MethodCall {
                                object: Box::new(expr),
                                method: name,
                                args,
                                named_args,
                                type_args: Some(types),
                                optional: false,
                            };
                        } else if self.check(&Token::LBrace) {
                            // obj.method<T> { ... } — 泛型方法调用 + 尾随闭包，
                            // 例如 std.unittest 的 Generators.generate<Int64> { ... }
                            let closure = match self.parse_primary()? {
                                e @ Expr::Lambda { .. } => e,
                                body => Expr::Lambda {
                                    params: vec![],
                                    param_annotated: vec![],
                                    return_type: None,
                                    body: Box::new(body),
                            parenthesized: false,
                                },
                            };
                            expr = Expr::MethodCall {
                                object: Box::new(expr),
                                method: name,
                                args: vec![closure],
                                named_args: vec![],
                                type_args: Some(types),
                                optional: false,
                            };
                        } else {
                            // 泛型方法引用：obj.method<T>（无调用括号）
                            // 例如 std.unittest mock 中的 let f = x.FUNC_GENERIC<E>
                            expr = Expr::MethodCall {
                                object: Box::new(expr),
                                method: name,
                                args: vec![],
                                named_args: vec![],
                                type_args: Some(types),
                                optional: false,
                            };
                        }
                    } else {
                        // 字段访问 obj.field
                        expr = Expr::Field {
                            object: Box::new(expr),
                            field: name,
                        };
                    }
                }
                Some(Token::As) => {
                    // 4.17(2)/4.28(25)/(26)：`as` / `is` 不满足结合性，
                    // `x as T as U`、`x as T is U` 非法；但括号可改变结合，
                    // `(x as T) is U` 合法——此时左操作数紧随右括号。
                    if matches!(expr, Expr::Cast { .. } | Expr::IsType { .. })
                        && !self.prev_token_is_rparen()
                    {
                        return self.bail(ParseError::UnexpectedToken(
                            Token::As,
                            "'as' / 'is' 不满足结合性，不能链式使用".to_string(),
                        ));
                    }
                    self.advance();
                    let target_ty = self.parse_type()?;
                    expr = Expr::Cast {
                        expr: Box::new(expr),
                        target_ty,
                    };
                }
                Some(Token::Incr) => {
                    // 4.28(8)/4.14(4)：`++` 不满足结合性，`x++ ++` 非法。
                    if matches!(expr, Expr::PostfixIncr(_)) {
                        return self.bail(ParseError::UnexpectedToken(
                            Token::Incr,
                            "'++' 不满足结合性，不能连续使用".to_string(),
                        ));
                    }
                    // 4.14(3)：`++` 只能作用于后缀表达式形式的左值（如 `(p+q)++` 非法）。
                    if !Self::is_incr_decr_target(&expr) {
                        return self.bail(ParseError::UnexpectedToken(
                            Token::Incr,
                            "'++' 只能作用于后缀表达式形式的左值（4.14(3)）".to_string(),
                        ));
                    }
                    // 1.2(8)：后缀一元运算符不能与操作数被换行分隔。
                    if self.newline_before_current() {
                        return self.bail(ParseError::UnexpectedToken(
                            Token::Incr,
                            "后缀运算符 '++' 与其操作数之间不能用换行分隔（1.2(8)）".to_string(),
                        ));
                    }
                    self.advance();
                    expr = Expr::PostfixIncr(Box::new(expr));
                }
                Some(Token::Decr) => {
                    // 4.28(9)/4.14(4)：`--` 不满足结合性，`x-- --` 非法。
                    if matches!(expr, Expr::PostfixDecr(_)) {
                        return self.bail(ParseError::UnexpectedToken(
                            Token::Decr,
                            "'--' 不满足结合性，不能连续使用".to_string(),
                        ));
                    }
                    // 4.14(4)：`--` 只能作用于后缀表达式形式的左值（含 `i--++` 等链式）。
                    if !Self::is_incr_decr_target(&expr) {
                        return self.bail(ParseError::UnexpectedToken(
                            Token::Decr,
                            "'--' 只能作用于后缀表达式形式的左值（4.14(4)）".to_string(),
                        ));
                    }
                    // 1.2(8)：后缀一元运算符不能与操作数被换行分隔。
                    if self.newline_before_current() {
                        return self.bail(ParseError::UnexpectedToken(
                            Token::Decr,
                            "后缀运算符 '--' 与其操作数之间不能用换行分隔（1.2(8)）".to_string(),
                        ));
                    }
                    self.advance();
                    expr = Expr::PostfixDecr(Box::new(expr));
                }
                Some(Token::Question) => {
                    // ? 运算符：expr? 提前返回 Err/None（要求外围函数返回
                    // Option/Result，由 sema 的 Expr::Try 臂判定——a04_10 负例
                    // 的 main 返回 Unit，`optionS?` 在该层报错）；
                    // 也支持可选调用尾随块：s?.f?{} / s?.f?{ ... }
                    self.advance();
                    let inner = Expr::Try(Box::new(expr));
                    if self.check(&Token::LBrace) {
                        let closure = self.parse_primary()?;
                        expr = Expr::Invoke {
                            callee: Box::new(inner),
                            args: vec![closure],
                            named_args: vec![],
                        };
                    } else {
                        expr = inner;
                    }
                }
                // P6: Trailing closure — f(args) { params => body } 或 expr.method { params => body }
                // 支持 Call、MethodCall、Field（如 .any { x => ... }），以及 Var（如 map { x => f(x) }）
                // 也支持 ConstructorCall（如 Array(n) { i => ... }）
                Some(Token::LBrace)
                    if !self.no_trailing_lambda
                        && !self.newline_before_current()
                        && matches!(
                            &expr,
                            Expr::Call { .. }
                                | Expr::MethodCall { .. }
                                | Expr::Field { .. }
                                | Expr::OptionalChain { .. }
                                | Expr::Var(_)
                                | Expr::ConstructorCall { .. }
                                | Expr::Invoke { .. }
                                // super(..) { λ } — super 构造调用的尾随 Lambda
                                | Expr::SuperCall { .. }
                                // w239a：`Enum.Variant { ... }` 限定变体构造的尾随闭包
                                // （官方 unittest/mock：`Action.Throw { exception }`）。
                                | Expr::VariantConst { .. }
                        ) =>
                {
                    // Peek ahead to check if this looks like a lambda: { ident => ... } or { => ... }
                    let looks_like_lambda = matches!(self.peek_next(), Some(Token::FatArrow))
                        || (crate::parser::is_binding_ident_token(self.peek_next())
                            && matches!(
                                self.peek_at(2),
                                Some(Token::FatArrow) | Some(Token::Colon) | Some(Token::Comma)
                            ));
                    let closure = if looks_like_lambda {
                        // Consume { and parse the lambda body
                        self.advance(); // consume {
                        if self.check(&Token::RBrace) {
                            // {} — 空 lambda（可选链 s?.f{} 等空体）
                            self.advance();
                            Expr::Lambda {
                                params: vec![],
                                param_annotated: vec![],
                                return_type: None,
                                body: Box::new(Expr::Block(vec![], None)),
                                parenthesized: false,
                            }
                        } else if self.check(&Token::FatArrow) {
                            // { => body } — 无参 lambda；body 可为语句块
                            self.advance();
                            let body = self.parse_lambda_body()?;
                            Expr::Lambda {
                                params: vec![],
                                param_annotated: vec![],
                                return_type: None,
                                body: Box::new(body),
                            parenthesized: false,
                            }
                        } else if let Some(Token::Comma) = self.peek_next() {
                            // { a, b, c => body } — 多参无类型 lambda（trailing closure）
                            let mut params = Vec::new();
                            let mut annotated = Vec::new();
                            loop {
                                // w88d(D3)：无类型多参 λ 形参名同样允许上下文关键字。
                                let name = match self.advance_ident() {
                                    Some(n) => n,
                                    None => {
                                        return match self.peek().cloned() {
                                            Some(tok) => self.bail(ParseError::UnexpectedToken(
                                                tok,
                                                "参数名".to_string(),
                                            )),
                                            None => self.bail(ParseError::UnexpectedEof),
                                        }
                                    }
                                };
                                // 参数可带类型注解：{ a, b: Int32 => ... }
                                let ty = if self.check(&Token::Colon) {
                                    self.advance();
                                    annotated.push(true);
                                    self.parse_type()?
                                } else {
                                    annotated.push(false);
                                    Type::Int64 // 默认使用 Int64，避免 TypeParam
                                };
                                params.push((name, ty));
                                if self.check(&Token::FatArrow) {
                                    self.advance();
                                    break;
                                }
                                if !self.check(&Token::Comma) {
                                    return self.bail(ParseError::UnexpectedToken(
                                        self.peek().cloned().unwrap_or(Token::Comma),
                                        "`,` 或 `=>`".to_string(),
                                    ));
                                }
                                self.advance();
                            }
                            let body = self.parse_lambda_body()?;
                            Expr::Lambda {
                                params,
                                param_annotated: annotated,
                                return_type: None,
                                body: Box::new(body),
                            parenthesized: false,
                            }
                        } else {
                            // { x: T, y: T => body } — 有参 lambda；body 可为语句块（let/var/for/return 等）
                            let (params, param_annotated) = self.parse_lambda_params()?;
                            self.expect(Token::FatArrow)?;
                            let body = self.parse_lambda_body()?;
                            Expr::Lambda {
                                params,
                                param_annotated,
                                return_type: None,
                                body: Box::new(body),
                            parenthesized: false,
                            }
                        }
                    } else {
                        // 表达式体尾随 lambda：f{-1} / obj.m{expr} / f{ stmt; expr }
                        // parse_primary 把 `{ ... }` 解析为 Lambda 或 Block，
                        // Block 在尾随 lambda 语义下等价于零参 lambda 的表达式体。
                        match self.parse_primary()? {
                            e @ Expr::Lambda { .. } => e,
                            body => Expr::Lambda {
                                params: vec![],
                                param_annotated: vec![],
                                return_type: None,
                                body: Box::new(body),
                            parenthesized: false,
                            },
                        }
                    };
                    expr = match expr {
                        Expr::Call {
                            name,
                            type_args,
                            args,
                            named_args: _,
                        } => {
                            let mut all_args = args;
                            all_args.push(closure);
                            Expr::Call {
                                name,
                                type_args,
                                args: all_args,
                                named_args: vec![],
                            }
                        }
                        Expr::MethodCall {
                            object,
                            method,
                            args,
                            named_args: _,
                            type_args,
                            optional,
                        } => {
                            let mut all_args = args;
                            all_args.push(closure);
                            Expr::MethodCall {
                                object,
                                method,
                                args: all_args,
                                named_args: vec![],
                                type_args,
                                optional,
                            }
                        }
                        Expr::Field {
                            object: obj,
                            field: method_name,
                        } => Expr::MethodCall {
                            object: obj,
                            method: method_name,
                            args: vec![closure],
                            named_args: vec![],
                            type_args: None,
                            optional: false,
                        },
                        Expr::OptionalChain { object, field, .. } => Expr::MethodCall {
                            object,
                            method: field,
                            args: vec![closure],
                            named_args: vec![],
                            type_args: None,
                            optional: true,
                        },
                        Expr::Var(func_name) => Expr::Call {
                            name: func_name,
                            type_args: None,
                            args: vec![closure],
                            named_args: vec![],
                        },
                        Expr::ConstructorCall {
                            name,
                            type_args,
                            args,
                            named_args: _,
                        } => {
                            let mut all_args = args;
                            all_args.push(closure);
                            Expr::ConstructorCall {
                                name,
                                type_args,
                                args: all_args,
                                named_args: vec![],
                            }
                        }
                        Expr::Invoke {
                            callee,
                            args,
                            named_args,
                        } => {
                            let mut all_args = args;
                            all_args.push(closure);
                            Expr::Invoke {
                                callee,
                                args: all_args,
                                named_args,
                            }
                        }
                        Expr::SuperCall {
                            method,
                            args,
                            named_args,
                        } => {
                            let mut all_args = args;
                            all_args.push(closure);
                            Expr::SuperCall {
                                method,
                                args: all_args,
                                named_args,
                            }
                        }
                        // w239a：`Enum.Variant { body }` → 变体载荷为尾随闭包。
                        // 已有载荷时按元组追加（`E.V(a) { ... }` 极少见，保守合并）。
                        Expr::VariantConst {
                            enum_name,
                            variant_name,
                            arg,
                            type_args,
                        } => {
                            let new_arg = match arg {
                                None => Some(Box::new(closure)),
                                Some(existing) => {
                                    let prev = *existing;
                                    Some(Box::new(Expr::Tuple(vec![prev, closure])))
                                }
                            };
                            Expr::VariantConst {
                                enum_name,
                                variant_name,
                                arg: new_arg,
                                type_args,
                            }
                        }
                        _ => unreachable!(),
                    };
                }
                _ => break,
            }
        }

        Ok(expr)
    }

    /// 从已有的 postfix 表达式继续解析二元操作符（用于模式中的守卫表达式）
    /// 处理 &&、||、??、|> 等，优先级与正常表达式一致
    pub(crate) fn parse_guard_binary_rest(&mut self, mut left: Expr) -> Result<Expr, ParseErrorAt> {
        // 比较运算（无选择器 match 的 case 表达式，如 `case score < 60 =>`）
        while let Some(op) = match self.peek() {
            Some(Token::Lt) => Some(BinOp::Lt),
            Some(Token::Gt) => Some(BinOp::Gt),
            Some(Token::LtEq) => Some(BinOp::LtEq),
            Some(Token::GtEq) => Some(BinOp::GtEq),
            Some(Token::Eq) => Some(BinOp::Eq),
            Some(Token::NotEq) => Some(BinOp::NotEq),
            _ => None,
        } {
            self.advance();
            let right = self.parse_relational()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        // && (比 || 优先级高)
        while self.check(&Token::AndAnd) {
            self.advance();
            let right = self.parse_bitwise_or()?;
            left = Expr::Binary {
                op: BinOp::LogicalAnd,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        // ||
        while self.check(&Token::OrOr) {
            self.advance();
            let right = self.parse_logical_and()?;
            left = Expr::Binary {
                op: BinOp::LogicalOr,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        // ??（右结合，4.28(36)）
        if self.check(&Token::QuestionQuestion) {
            self.advance();
            let right = self.parse_null_coalesce()?;
            left = Expr::NullCoalesce {
                option: Box::new(left),
                default: Box::new(right),
            };
        }
        // |>
        while self.check(&Token::Pipeline) {
            self.advance();
            let right = self.parse_null_coalesce()?;
            left = Expr::Binary {
                op: BinOp::Pipeline,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    /// 词法层把以小数点开头的浮点字面量（`.5`、`.2e3`、`.23f32`）拆成了
    /// `Dot` + 数字 token。当前 token 是 `Dot` 且下一个是数字时，用源码切片
    /// 重建原始字面量文本并解析为浮点数。
    ///
    /// 调用前提：`self.peek()` 为 `Dot`。成功时消费两个 token 并返回数值。
    pub(crate) fn try_leading_dot_float(&mut self) -> Option<(f64, Option<FloatSuffix>)> {
        if !self.check(&Token::Dot) {
            return None;
        }
        let numeric = matches!(
            self.peek_next(),
            Some(Token::Integer(_))
                | Some(Token::Float(_))
                | Some(Token::Float32(_))
                | Some(Token::Float64Suffix(_))
        );
        if !numeric {
            return None;
        }
        let tok_idx = self.pos;
        let start = self.tokens.get(tok_idx)?.0;
        let end = self.tokens.get(tok_idx + 1)?.2;
        let raw = self.source.get(start..end)?.to_string();
        let mut text: String = raw.chars().filter(|c| *c != '_').collect();
        let suffix = if text.ends_with("f64") {
            Some(FloatSuffix::F64)
        } else if text.ends_with("f32") {
            Some(FloatSuffix::F32)
        } else if text.ends_with("f16") {
            Some(FloatSuffix::F16)
        } else if text.ends_with('f') {
            Some(FloatSuffix::F32)
        } else {
            None
        };
        for s in ["f64", "f32", "f16"] {
            if text.ends_with(s) {
                text.truncate(text.len() - s.len());
                break;
            }
        }
        if text.ends_with('f') {
            text.pop();
        }
        if !text.starts_with('.') {
            return None;
        }
        let value = format!("0{}", text).parse::<f64>().ok()?;
        self.advance(); // Dot
        self.advance(); // 数字 token
        Some((value, suffix))
    }

    /// 当前（刚被 `advance` 消费的）字面量 token 的源码文本。
    fn prev_token_slice(&self) -> Option<&str> {
        let idx = self.pos.checked_sub(1)?;
        let (start, _, end) = self.tokens.get(idx)?;
        self.source.get(*start..*end)
    }

    /// 浮点字面量 token 的显式后缀：以源码文本判别 `f16` / `f32` / `f64` / `f`
    /// 后缀（词法层为把 `f16` 与 `f32` 同化为同一 token，故此处回看原文）。
    /// 无显式后缀（含十六进制浮点）返回 None。
    fn prev_float_suffix(&self) -> Option<FloatSuffix> {
        let text: String = self
            .prev_token_slice()?
            .chars()
            .filter(|c| *c != '_')
            .collect();
        if text.ends_with("f64") {
            Some(FloatSuffix::F64)
        } else if text.ends_with("f32") || text.ends_with('f') {
            Some(FloatSuffix::F32)
        } else if text.ends_with("f16") {
            Some(FloatSuffix::F16)
        } else {
            None
        }
    }

    /// 十进制整数字面量的原始数值是否超出 `i64::MAX`（词法层已回绕为负数）。
    ///
    /// `suffix` 为已确认的有符号后缀（`i8`/`i16`/`i32`/`i64`）或 None（无后缀）。
    /// 返回原始 `u64` 值；`0x`/`0o`/`0b` 前缀按位模式处理，不判定溢出。
    fn prev_integer_overflow(&self, suffix: Option<IntSuffix>) -> Option<u64> {
        let mut body: String = self
            .prev_token_slice()?
            .chars()
            .filter(|c| *c != '_')
            .collect();
        if body.starts_with("0x")
            || body.starts_with("0X")
            || body.starts_with("0o")
            || body.starts_with("0O")
            || body.starts_with("0b")
            || body.starts_with("0B")
        {
            return None;
        }
        if let Some(suf) = suffix {
            let s = match suf {
                IntSuffix::I8 => "i8",
                IntSuffix::I16 => "i16",
                IntSuffix::I32 => "i32",
                IntSuffix::I64 => "i64",
                IntSuffix::U8 => "u8",
                IntSuffix::U16 => "u16",
                IntSuffix::U32 => "u32",
                IntSuffix::U64 => "u64",
            };
            if body.ends_with(s) {
                body.truncate(body.len() - s.len());
            }
        }
        if !body.bytes().all(|b| b.is_ascii_digit()) || body.is_empty() {
            return None;
        }
        let v: u64 = body.parse().ok()?;
        if v > i64::MAX as u64 {
            Some(v)
        } else {
            None
        }
    }

    /// 整数字面量作为表达式主元，并在其后识别范围表达式（`a..b` / `a..=b`）。
    ///
    /// `lit` 为已构造好的字面量表达式（保留无后缀 / 带后缀的区分）。
    fn finish_int_primary(&mut self, lit: Expr) -> Result<Expr, ParseErrorAt> {
        if self.check(&Token::DotDot) || self.check(&Token::DotDotEq) {
            let inclusive = self.check(&Token::DotDotEq);
            self.advance();
            // 支持开放式范围 2.. (没有结束值)
            let end_start = self.pos;
            let end = if self.check(&Token::RBracket)
                || self.check(&Token::RParen)
                || self.check(&Token::Comma)
            {
                // 2.. 后面是 ] 或 ) 或 , 说明是开放式范围
                Box::new(Expr::Integer(i64::MAX))
            } else {
                // 结束值：范围运算符优先级最低，按完整表达式解析（如 1..3 + 3）
                Box::new(self.parse_pipeline()?)
            };
            let end_end = self.pos;
            // P2.6: 可选步长 `: step`（支持负步长 -1）
            // cjc 区分性行为（1.0.5 实测）：步长端点顶层为位逻辑/关系/逻辑/
            // 空值合并运算时，`:` 不被接受（整体括号组除外）。
            let step = if self.check(&Token::Colon) {
                if Self::range_step_end_rejects(&end)
                    && !self.span_is_whole_group(end_start, end_end)
                {
                    return self.bail(ParseError::Message(
                        "范围步长 `:` 不能紧跟位逻辑/关系/逻辑运算构成的端点表达式（4.19(3)）"
                            .to_string(),
                    ));
                }
                self.advance();
                Some(Box::new(self.parse_pipeline()?))
            } else {
                None
            };
            // 4.28(32)/(33)：范围运算符不满足结合性。步长中再次出现范围
            // （如 `0..=2:1..=3:1`）非法；结束值的嵌套由语义检查统一判定
            // （见 1.4(23) "范围表达式不能嵌套"），以保持既有诊断形态。
            if matches!(step.as_deref(), Some(Expr::Range { .. })) {
                return self.bail(ParseError::UnexpectedToken(
                    self.peek().cloned().unwrap_or(Token::DotDot),
                    "范围运算符 '..' / '..=' 不满足结合性，不能连续使用".to_string(),
                ));
            }
            return Ok(Expr::Range {
                start: Box::new(lit),
                end,
                inclusive,
                step,
            });
        }
        Ok(lit)
    }

    /// 当整数字面量起点范围被 `parse_primary` 在紧结合层提前吞掉 `..` 时
    /// （如 `a.size - 2..a.size` 中的右操作数 `2..a.size`），本应按范围运算符
    /// 最低优先级还原为 `(a.size - 2)..a.size`。仅对算术/位/移位运算右操作数
    /// 提升，避免影响其它运算符的语义。
    fn lift_trailing_literal_range(e: Expr) -> Expr {
        match e {
            Expr::Binary { op, left, right } => {
                let liftable = matches!(
                    op,
                    BinOp::Add
                        | BinOp::Sub
                        | BinOp::Mul
                        | BinOp::Div
                        | BinOp::Mod
                        | BinOp::BitAnd
                        | BinOp::BitOr
                        | BinOp::BitXor
                        | BinOp::Shl
                        | BinOp::Shr
                );
                if !liftable {
                    return Expr::Binary { op, left, right };
                }
                match *right {
                    Expr::Range { start, end, inclusive, step }
                        if step.is_none()
                            && matches!(
                                &*start,
                                Expr::Integer(_)
                                    | Expr::IntegerSuffixed(..)
                                    | Expr::IntegerOverflow(..)
                            ) =>
                    {
                        // `left op start..end` → `(left op start)..end`
                        Expr::Range {
                            start: Box::new(Expr::Binary { op, left, right: start }),
                            end,
                            inclusive,
                            step,
                        }
                    }
                    other => Expr::Binary {
                        op,
                        left,
                        right: Box::new(other),
                    },
                }
            }
            other => other,
        }
    }

    /// 解析基础表达式
    pub(crate) fn parse_primary(&mut self) -> Result<Expr, ParseErrorAt> {
        // 循环表达式作为值使用（如 `let x = for (...) { ... }`）：
        // 语句形式解析后包成 Block 表达式，类型为 Unit。
        if matches!(
            self.peek(),
            Some(Token::For) | Some(Token::While) | Some(Token::Do)
        ) || (self.check(&Token::Loop) && matches!(self.peek_next(), Some(Token::LBrace)))
        {
            let stmt = self.parse_stmt()?;
            return Ok(Expr::Block(vec![stmt], None));
        }
        // 前置小数点浮点字面量 `.5`：词法层拆成 Dot + 数字
        if self.check(&Token::Dot) {
            if let Some((value, suf)) = self.try_leading_dot_float() {
                return Ok(match suf {
                    Some(FloatSuffix::F16) => Expr::FloatSuffixed(value, FloatSuffix::F16),
                    Some(FloatSuffix::F32) => Expr::Float32(value as f32),
                    Some(FloatSuffix::F64) => Expr::FloatSuffixed(value, FloatSuffix::F64),
                    None => Expr::Float(value),
                });
            }
        }
        // w88d(D3)：上下文关键字（修饰符）作表达式标识符——如 λ 形参名 `open`
        // 在体内的引用（`{ open: Int64 => open + 1 }`）。规范化为标识符 token
        // 后交回下方 Ident 分支（Var / 调用）。`open` 等仅在修饰符位置是关键字。
        if crate::parser::is_modifier_keyword_token(self.peek()) {
            if let Some(name) = self.advance_ident() {
                self.pushback = Some(Token::Ident(name));
            }
        }
        match self.advance() {
            // 宏调用 @MacroName 或 @MacroName(args)
            Some(Token::At) => {
                self.pos -= 1; // 回退，让 parse_macro_call 重新消费 @
                self.parse_macro_call()
            }
            // `_` 通配符表达式：宏实参（如 @On(a.intOpt(_))）以及
            // 解构赋值左侧（如 `(c.f, _) = pair`）。仅在此处作为 Var("_") 接纳，
            // 后续由赋值目标转换/宏处理决定其语义。
            Some(Token::Underscore) => {
                Ok(Expr::Var("_".to_string()))
            }
            Some(Token::Integer(n)) => {
                // 整数字面量后缀已在词法层识别为独立 token（`IntegerSuffixed`），
                // 此处不再向后窥探并吞掉同名标识符（否则会跨行吞掉变量名）。
                // 十进制超 i64::MAX 的字面量在词法层已回绕为负数：回看原文保留
                // 原始值，供语义层在确定的有符号上下文报错（2.1.1(9)）。
                if n < 0 {
                    if let Some(v) = self.prev_integer_overflow(None) {
                        return self.finish_int_primary(Expr::IntegerOverflow(v, None));
                    }
                }
                self.finish_int_primary(Expr::Integer(n))
            }
            Some(Token::IntegerRadix(n)) => {
                // 进制前缀整数（0x/0o/0b）：AST 形态与 Integer 相同；
                // “进制字面量不能初始化 Float 注解”的检查在 stmt.rs 声明处
                // 以 token 形态完成（AST 不保留进制信息）。
                self.finish_int_primary(Expr::Integer(n))
            }
            Some(Token::IntegerSuffixed((n, suf))) => {
                // 有符号后缀的十进制字面量超界（如 `9223372036854775808i64`）
                if !suf.is_unsigned() && n < 0 {
                    if let Some(v) = self.prev_integer_overflow(Some(suf)) {
                        return self.finish_int_primary(Expr::IntegerOverflow(
                            v,
                            Some(suf),
                        ));
                    }
                }
                self.finish_int_primary(Expr::IntegerSuffixed(n, suf))
            }
            Some(Token::Float(f)) => Ok(Expr::Float(f)),
            Some(Token::Float64Suffix(f)) => Ok(Expr::FloatSuffixed(f, FloatSuffix::F64)),
            Some(Token::Float32(f)) => {
                if self.prev_float_suffix() == Some(FloatSuffix::F16) {
                    Ok(Expr::FloatSuffixed(f as f64, FloatSuffix::F16))
                } else {
                    Ok(Expr::Float32(f))
                }
            }
            Some(Token::This) => match self.receiver_name.clone() {
                Some(n) => Ok(Expr::Var(n)),
                None => self.bail_at(
                    ParseError::UnexpectedToken(Token::This, "this 仅可在方法体内使用".to_string()),
                    self.at_prev(),
                ),
            },
            Some(Token::Super) => {
                // 规范 6.1.2.4(17)：静态成员函数不能引用 super
                if self.in_static_method {
                    return self.bail_at(
                        ParseError::UnexpectedToken(
                            Token::Super,
                            "静态方法不能使用 super".to_string(),
                        ),
                        self.at_prev(),
                    );
                }
                if self.check(&Token::LParen) {
                    self.advance();
                    let (args, named_args) = self.parse_args()?;
                    self.expect(Token::RParen)?;
                    Ok(Expr::SuperCall {
                        method: "init".to_string(),
                        args,
                        named_args,
                    })
                } else if self.check(&Token::Dot) {
                    self.advance();
                    let field_or_method = match self.advance() {
                        Some(Token::Ident(m)) => m,
                        Some(tok) => {
                            return self.bail(ParseError::UnexpectedToken(
                                tok,
                                "字段名或方法名".to_string(),
                            ))
                        }
                        None => return self.bail(ParseError::UnexpectedEof),
                    };
                    // 检查是否为方法调用 super.method(...) 或字段访问 super.field
                    // 也支持泛型方法调用 super.method<T>(...)
                    if self.check(&Token::Lt) {
                        let _ = self.parse_opt_type_args()?;
                    }
                    if self.check(&Token::LParen) {
                        self.advance();
                        let (args, named_args) = self.parse_args()?;
                        self.expect(Token::RParen)?;
                        Ok(Expr::SuperCall {
                            method: field_or_method,
                            args,
                            named_args,
                        })
                    } else {
                        // super.field 字段访问 - 转换为 Expr::SuperFieldAccess
                        Ok(Expr::SuperFieldAccess {
                            field: field_or_method,
                        })
                    }
                } else if self.check(&Token::LBracket) {
                    // super[i] — 由外层后缀解析继续处理索引
                    Ok(Expr::Var("super".to_string()))
                } else {
                    self.bail(ParseError::UnexpectedToken(
                        self.peek().cloned().unwrap_or(Token::Dot),
                        "super. 或 super(".to_string(),
                    ))
                }
            }
            Some(Token::ByteLit(b)) => Ok(Expr::Integer(b as i64)),
            // w133a：单引号单字符字面量 `'a'` 在 cjc 1.0.5 中是 1 字符 String（非 Rune）。
            // 仅 `r'a'` 前缀字面量（RuneLit）才是 Rune；两者的隐式转换只在
            // 初始化/赋值/模式三处由 sema 放行、CHIR 按码点降低。
            Some(Token::CharLit(c)) => Ok(Expr::String(c.to_string())),
            Some(Token::RuneLit(c)) => Ok(Expr::Rune(c)),
            Some(Token::True) => Ok(Expr::Bool(true)),
            Some(Token::False) => Ok(Expr::Bool(false)),
            Some(Token::StringLit(s)) | Some(Token::BacktickStringLit(s)) => {
                self.parse_string_or_interpolated(s)
            }
            Some(Token::MultiLineStringLit(s)) => self.parse_multiline_string(s),
            Some(Token::RawStringLit(s)) => {
                // w214a：仓颉的 `r"x"` 是 Rune 字面量（官方 characters.md 用
                // `let b: Rune = r"b"`；cjc 对多字符报 "rune literal may only
                // contain one character"）。此前按原始字符串处理成 String，
                // 使 `f(r"C")` 实参类型不匹配。单字符按 Rune、其余保守保留 String。
                let mut it = s.chars();
                match (it.next(), it.next()) {
                    (Some(c), None) => Ok(Expr::Rune(c)),
                    _ => Ok(Expr::String(s)),
                }
            }
            Some(Token::HashRawStringLit(s)) | Some(Token::SingleQuoteStringLit(s)) => {
                Ok(Expr::String(s))
            }
            // Option/Result 构造器（允许 Some(e1,e2,...) 解析为 Some(Tuple(...))）
            Some(Token::Some) => {
                // 支持 Some<T>(value) 泛型语法
                if self.check(&Token::Lt) {
                    let _type_args = self.parse_opt_type_args()?;
                }
                self.expect(Token::LParen)?;
                let first = self.parse_expr()?;
                let value = if self.check(&Token::Comma) {
                    let mut elts = vec![first];
                    while self.check(&Token::Comma) {
                        self.advance();
                        elts.push(self.parse_expr()?);
                    }
                    Expr::Tuple(elts)
                } else {
                    first
                };
                self.expect(Token::RParen)?;
                Ok(Expr::Some(Box::new(value)))
            }
            Some(Token::None) => {
                // 支持 None<T> 泛型语法。w132c：显式类型实参需保留——此前丢弃后
                // 无法区分 `let n = None`（无期望类型，cjc 拒收）与 `var n = None<C>`
                // （合法）。在 Expr::None 上记录 typed 标记（不改运行期形态）。
                let mut typed = false;
                if self.check(&Token::Lt) {
                    if let Some(tas) = self.parse_opt_type_args()? {
                        typed = !tas.is_empty();
                    }
                }
                Ok(Expr::None { typed })
            }
            Some(Token::Ok) => {
                // w85a(D13)：支持 Ok<T>(value) 显式类型实参（与 Some<T> 一致，
                // 类型实参在此仅作语法接受，值类型由上下文推断）。
                if self.check(&Token::Lt) {
                    let _type_args = self.parse_opt_type_args()?;
                }
                self.expect(Token::LParen)?;
                let first = self.parse_expr()?;
                let value = if self.check(&Token::Comma) {
                    let mut elts = vec![first];
                    while self.check(&Token::Comma) {
                        self.advance();
                        elts.push(self.parse_expr()?);
                    }
                    Expr::Tuple(elts)
                } else {
                    first
                };
                self.expect(Token::RParen)?;
                Ok(Expr::Ok(Box::new(value)))
            }
            Some(Token::Err) => {
                // w85a(D13)：支持 Err<T>(value) 显式类型实参。
                if self.check(&Token::Lt) {
                    let _type_args = self.parse_opt_type_args()?;
                }
                self.expect(Token::LParen)?;
                let first = self.parse_expr()?;
                let value = if self.check(&Token::Comma) {
                    let mut elts = vec![first];
                    while self.check(&Token::Comma) {
                        self.advance();
                        elts.push(self.parse_expr()?);
                    }
                    Expr::Tuple(elts)
                } else {
                    first
                };
                self.expect(Token::RParen)?;
                Ok(Expr::Err(Box::new(value)))
            }
            // 类型转换/构造函数 T(e) 或 T(e1, e2, ...) - cjc 兼容；无 ( 时视为类型名引用 Var("Rune") 等
            Some(tok)
                if matches!(
                    tok,
                    Token::TypeInt64
                        | Token::TypeInt32
                        | Token::TypeInt16
                        | Token::TypeInt8
                        | Token::TypeIntNative
                        | Token::TypeUIntNative
                        | Token::TypeUInt64
                        | Token::TypeUInt32
                        | Token::TypeUInt16
                        | Token::TypeUInt8
                        | Token::TypeFloat64
                        | Token::TypeFloat32
                        | Token::TypeFloat16
                        | Token::TypeBool
                        | Token::TypeRune
                        | Token::TypeString
                ) =>
            {
                let name = match tok {
                    Token::TypeInt64 => "Int64",
                    Token::TypeInt32 => "Int32",
                    Token::TypeInt16 => "Int16",
                    Token::TypeInt8 => "Int8",
                    Token::TypeIntNative => "IntNative",
                    Token::TypeUIntNative => "UIntNative",
                    Token::TypeUInt64 => "UInt64",
                    Token::TypeUInt32 => "UInt32",
                    Token::TypeUInt16 => "UInt16",
                    Token::TypeUInt8 => "UInt8",
                    Token::TypeFloat64 => "Float64",
                    Token::TypeFloat32 => "Float32",
                    Token::TypeFloat16 => "Float16",
                    Token::TypeBool => "Bool",
                    Token::TypeRune => "Rune",
                    Token::TypeString => "String",
                    _ => unreachable!(),
                };
                if self.check(&Token::LParen) {
                    self.advance();
                    let (args, named_args) = self.parse_args()?;
                    self.expect(Token::RParen)?;
                    Ok(Expr::Call {
                        name: name.to_string(),
                        type_args: None,
                        args,
                        named_args,
                    })
                } else if self.check(&Token::Lt) {
                    let type_args = self.parse_opt_type_args()?.unwrap_or_default();
                    Ok(Expr::Call {
                        name: name.to_string(),
                        type_args: Some(type_args),
                        args: vec![],
                        named_args: vec![],
                    })
                } else {
                    // 不 advance：类型名已由 match 消费，留 '.' 给后续 postfix 解析为 UInt64.Max
                    Ok(Expr::Var(name.to_string()))
                }
            }
            // Option<T> / Result<T,E> 作为表达式（Option<String>.None、Result<Int64,String>.Ok(x) 等）
            Some(Token::TypeOption) => {
                let name = "Option".to_string();
                if self.check(&Token::LParen) {
                    self.advance();
                    let (args, named_args) = self.parse_args()?;
                    self.expect(Token::RParen)?;
                    Ok(Expr::Call {
                        name,
                        type_args: None,
                        args,
                        named_args,
                    })
                } else if self.check(&Token::Lt) {
                    let type_args = self.parse_opt_type_args()?.unwrap_or_default();
                    Ok(Expr::Call {
                        name,
                        type_args: Some(type_args),
                        args: vec![],
                        named_args: vec![],
                    })
                } else {
                    Ok(Expr::Var(name))
                }
            }
            Some(Token::TypeResult) => {
                let name = "Result".to_string();
                if self.check(&Token::LParen) {
                    self.advance();
                    let (args, named_args) = self.parse_args()?;
                    self.expect(Token::RParen)?;
                    Ok(Expr::Call {
                        name,
                        type_args: None,
                        args,
                        named_args,
                    })
                } else if self.check(&Token::Lt) {
                    let type_args = self.parse_opt_type_args()?.unwrap_or_default();
                    Ok(Expr::Call {
                        name,
                        type_args: Some(type_args),
                        args: vec![],
                        named_args: vec![],
                    })
                } else {
                    Ok(Expr::Var(name))
                }
            }
            // throw 表达式
            Some(Token::Throw) => {
                let value = self.parse_expr()?;
                Ok(Expr::Throw(Box::new(value)))
            }
            // return 在表达式上下文（如 match arm body）解析为 Expr::Return
            Some(Token::Return) => {
                let value = if self.check(&Token::RBrace)
                    || self.check(&Token::Semicolon)
                    || self.check(&Token::Comma)
                    || self.check(&Token::RParen)
                    // w153a：`return` 后换行紧跟另一条 `return`（cjc 报 "possibly
                    // confusing line terminator between 'return' and 'return'"）时，
                    // 外层按**裸 return** 处理，而非把下一行 `return …` 当作返回值
                    // （此前误解析为 `return return …`，sema 按 Int64 函数放行，
                    // 与 cjc 拒收相左——b152c_n01）。仅对下一行为 `return` 的歧义
                    // 形态生效，避免影响真正跨行的返回值表达式。
                    || (self.newline_before_current()
                        && matches!(self.peek(), Some(Token::Return)))
                {
                    None
                } else {
                    // w125a：`cond || return` 后换行接赋值语句（`g = g + 10`）——
                    // 赋值不是表达式，cjc 把 `return` 视为无值返回，赋值作为下一条
                    // 语句（b125a 实测 nl09：g=12）。此处解析出左值后发现赋值运算符
                    // 时回退位置、按无值 return 处理（此前把 `g` 当返回值后在 `=` 处
                    // 报「缺少语句分隔符」）。
                    let saved_pos = self.pos;
                    let saved_pushback = self.pushback.clone();
                    let v = self.parse_expr()?;
                    if matches!(
                        self.peek(),
                        Some(Token::Assign)
                            | Some(Token::PlusEq)
                            | Some(Token::MinusEq)
                            | Some(Token::StarEq)
                            | Some(Token::SlashEq)
                            | Some(Token::PercentEq)
                    ) {
                        self.pos = saved_pos;
                        self.pushback = saved_pushback;
                        None
                    } else {
                        Some(Box::new(v))
                    }
                };
                Ok(Expr::Return(value))
            }
            Some(Token::Break) => Ok(Expr::Break),
            Some(Token::Continue) => Ok(Expr::Continue),
            // try 块（支持 try-catch-finally 和 try-with-resources）
            Some(Token::Try) => {
                // P6: try-with-resources: try (resource = expr) { ... }
                let resources = if self.check(&Token::LParen) {
                    let saved_pos = self.pos;
                    self.advance();
                    // 检查是否是 try (let/var name = expr) 或 try (name = expr) 形式
                    let has_let_var = matches!(self.peek(), Some(Token::Let) | Some(Token::Var));
                    // 或者 name = expr（不带 let/var 的资源绑定）
                    // 或者 name: Type = expr（带类型注解的资源绑定）
                    let has_bare_assign = matches!(self.peek(), Some(Token::Ident(_)))
                        && matches!(self.peek_at(1), Some(Token::Assign) | Some(Token::Colon));
                    if has_let_var || has_bare_assign {
                        let mut res = Vec::new();
                        loop {
                            // 跳过可选的 let/var
                            if matches!(self.peek(), Some(Token::Let) | Some(Token::Var)) {
                                self.advance();
                            }
                            let name = self.advance_ident().ok_or_else(|| ParseErrorAt {
                                error: ParseError::UnexpectedEof,
                                byte_start: self.at().0,
                                byte_end: self.at().1,
                            })?;
                            // 可选的类型注解 name: Type
                            if self.check(&Token::Colon) {
                                self.advance();
                                let _ = self.parse_type()?;
                            }
                            self.expect(Token::Assign)?;
                            let expr = self.parse_expr()?;
                            res.push((name, expr));
                            if !self.check(&Token::Comma) {
                                break;
                            }
                            self.advance(); // consume comma
                        }
                        self.expect(Token::RParen)?;
                        res
                    } else {
                        // Not try-with-resources, restore position
                        self.pos = saved_pos;
                        vec![]
                    }
                } else {
                    vec![]
                };
                self.expect(Token::LBrace)?;
                let body = self.parse_stmts()?;
                self.expect(Token::RBrace)?;
                // catch 是可选的（try-with-resources 或 try-finally 可无 catch）
                if !self.check(&Token::Catch) && !self.check(&Token::Finally) {
                    // 12.1.1(2)：普通 try 表达式必须至少有一个 catch 或 finally 块；
                    // 仅 try-with-resources（带资源声明）允许两者都没有。
                    if resources.is_empty() {
                        let tok = self.peek().cloned().unwrap_or(Token::Semicolon);
                        return self.bail(ParseError::UnexpectedToken(
                            tok,
                            "try 表达式至少需要一个 catch 或 finally 块（12.1.1(2)）".to_string(),
                        ));
                    }
                    // try-with-resources without catch/finally: auto-generate empty finally
                    return Ok(Expr::TryBlock {
                        resources,
                        body,
                        catch_var: None,
                        catch_type: None,
                        catch_types: vec![],
                        catch_body: vec![],
                        catch_clauses: vec![],
                        finally_body: Some(vec![]),
                    });
                }
                if self.check(&Token::Finally) {
                    // try-finally without catch
                    self.advance();
                    self.expect(Token::LBrace)?;
                    let finally_stmts = self.parse_stmts()?;
                    self.expect(Token::RBrace)?;
                    return Ok(Expr::TryBlock {
                        resources,
                        body,
                        catch_var: None,
                        catch_type: None,
                        catch_types: vec![],
                        catch_body: vec![],
                        catch_clauses: vec![],
                        finally_body: Some(finally_stmts),
                    });
                }
                self.expect(Token::Catch)?;
                // w58a：完整解析全部 catch 子句（此前仅保留第一个、其余丢弃，
                // 导致多 catch 的运行期类型分派无法实现）。
                let mut catch_clauses: Vec<crate::ast::CatchClause> = Vec::new();
                loop {
                    let (var, catch_types) = if self.check(&Token::LParen) {
                        self.advance();
                        let var = match self.advance() {
                            Some(Token::Ident(v)) => Some(v),
                            Some(Token::Underscore) => None, // catch (_: Type)
                            _ => return self.bail(ParseError::UnexpectedEof),
                        };
                        // P2: catch (e: Exception) 或 catch (e: E1 | E2) 异常类型模式
                        let mut catch_types: Vec<crate::ast::Type> = Vec::new();
                        if self.check(&Token::Colon) {
                            self.advance();
                            let ty = self.parse_type()?;
                            catch_types.push(ty);
                            // 保留多异常类型的全部类型（12.1.1(20)/(22)）。
                            while self.check(&Token::Pipe) {
                                self.advance();
                                let extra = self.parse_type()?;
                                catch_types.push(extra);
                            }
                        }
                        self.expect(Token::RParen)?;
                        (var, catch_types)
                    } else {
                        (None, Vec::new())
                    };
                    self.expect(Token::LBrace)?;
                    let catch_body = self.parse_stmts()?;
                    self.expect(Token::RBrace)?;
                    catch_clauses.push(crate::ast::CatchClause {
                        var,
                        types: catch_types,
                        body: catch_body,
                    });
                    // 多个 catch 子句：继续解析下一个。
                    if self.check(&Token::Catch) {
                        self.advance();
                    } else {
                        break;
                    }
                }
                // 兼容字段：取第一个 catch 子句（旧 lowering/其它遍历使用）。
                let (catch_var, catch_type, catch_types, catch_body) =
                    match catch_clauses.first() {
                        Some(c) => (
                            c.var.clone(),
                            c.types.first().cloned(),
                            c.types.clone(),
                            c.body.clone(),
                        ),
                        None => (None, None, Vec::new(), Vec::new()),
                    };
                // 解析可选的 finally 块
                let finally_body = if self.check(&Token::Finally) {
                    self.advance();
                    self.expect(Token::LBrace)?;
                    let stmts = self.parse_stmts()?;
                    self.expect(Token::RBrace)?;
                    Some(stmts)
                } else {
                    None
                };
                Ok(Expr::TryBlock {
                    resources,
                    body,
                    catch_var,
                    catch_type,
                    catch_types,
                    catch_body,
                    catch_clauses,
                    finally_body,
                })
            }
            // 关键字 quote 在表达式上下文中当作标识符（如 quote(...) 宏调用）
            // quote(...) 内容是原始 token 序列，不能用表达式解析器处理（内部可能含关键字如 extend）
            Some(Token::Quote) => {
                if self.check(&Token::LParen) {
                    self.advance(); // 消费 '('
                    // w64a：流水线已把 quote 内容替换为 `__Q__(interp, ...)`，
                    // 保留代码插值表达式用于类型检查（14.1.1(6)/14.1.2(4)）。
                    if matches!(self.peek(), Some(Token::Ident(n)) if n == "__Q__")
                        && matches!(self.peek_next(), Some(Token::LParen))
                    {
                        self.advance(); // __Q__
                        self.advance(); // '('
                        let args_start = self.pos;
                        let mut interps: Vec<Expr> = Vec::new();
                        let mut parse_failed = false;
                        if !self.check(&Token::RParen) {
                            loop {
                                match self.parse_expr() {
                                    Ok(e) => interps.push(e),
                                    Err(_) => {
                                        parse_failed = true;
                                        break;
                                    }
                                }
                                if self.check(&Token::Comma) {
                                    self.advance();
                                } else {
                                    break;
                                }
                            }
                        }
                        if parse_failed {
                            // 插值无法按表达式解析：放弃检查，跳过 __Q__(...) 的剩余内容。
                            self.pos = args_start;
                            self.pushback = None;
                            let mut depth = 1i32;
                            while depth > 0 {
                                match self.advance() {
                                    Some(Token::LParen) => depth += 1,
                                    Some(Token::RParen) => depth -= 1,
                                    Some(_) => {}
                                    None => return self.bail(ParseError::UnexpectedEof),
                                }
                            }
                            self.expect(Token::RParen)?; // quote 的 ')'
                            return Ok(Expr::Quote {
                                interpolations: Vec::new(),
                            });
                        }
                        self.expect(Token::RParen)?; // __Q__ 的 ')'
                        self.expect(Token::RParen)?; // quote 的 ')'
                        return Ok(Expr::Quote { interpolations: interps });
                    }
                    // 未经流水线转换的源码（单元测试等）：跳过完整内容，平衡括号计数。
                    let mut depth = 1usize;
                    while depth > 0 {
                        match self.advance() {
                            // 14.1.2(4)：quote 内 `$` 必须作为前缀插值（$ident 或 $(expr)），
                            // 其后再无操作数（如 `x$`、`(x)$`）为语法错误。
                            Some(Token::Dollar) => {
                                if matches!(self.peek(), Some(Token::RParen) | None) {
                                    return self.bail(ParseError::UnexpectedToken(
                                        Token::Dollar,
                                        "quote 中的 '$' 后缺少插值操作数".to_string(),
                                    ));
                                }
                            }
                            Some(Token::LParen) => depth += 1,
                            Some(Token::RParen) => depth -= 1,
                            None => return self.bail(ParseError::UnexpectedEof),
                            _ => {}
                        }
                    }
                    return Ok(Expr::Quote {
                        interpolations: Vec::new(),
                    });
                }
                // 不跟 ( 时，当作普通标识符
                // 14(3)：quote 表达式必须以 `quote(...)` 形式书写——`quote`、
                // `quote{...}`、`quote[...]` 均为语法错误。
                return self.bail(ParseError::UnexpectedToken(
                    Token::Ident("quote".to_string()),
                    "quote 表达式必须写成 quote(...)（14(3)）".to_string(),
                ));
            }
            // w88a（D3）：规范 1.1(6) 及 cjc 1.0.5 实测允许作标识符的修饰符
            // 关键字（open/sealed/abstract/override/private/protected/public/
            // redef）在表达式标识符位置按普通变量接受；它们只在声明修饰符位置
            // 作关键字。此前 `let open = 5` 可声明但 `open + 1` 处报
            // "意外的 token: Open, 期望: 表达式"。
            Some(Token::Open) => Ok(Expr::Var("open".to_string())),
            Some(Token::Sealed) => Ok(Expr::Var("sealed".to_string())),
            Some(Token::Abstract) => Ok(Expr::Var("abstract".to_string())),
            Some(Token::Override) => Ok(Expr::Var("override".to_string())),
            Some(Token::Private) => Ok(Expr::Var("private".to_string())),
            Some(Token::Protected) => Ok(Expr::Var("protected".to_string())),
            Some(Token::Public) => Ok(Expr::Var("public".to_string())),
            Some(Token::Redef) => Ok(Expr::Var("redef".to_string())),
            Some(Token::Ident(name)) => {
                // 仅当首字母大写时解析为枚举变体 (Color.Red)，否则 . 后续为字段/方法
                // 变体名也必须首字母大写，避免将静态方法 Point.origin() 误解析
                let looks_like_type = name
                    .chars()
                    .next()
                    .map(|c| c.is_uppercase())
                    .unwrap_or(false);
                // w136b：已声明的类型名同样视为构造调用（cjc 允许小写类型名，
                // 如 conformance a07 的 `myIterator`）。仅影响 `Name(...)` /
                // `Name { ... }` 的分类，不改变 `.` 枚举变体启发式。
                let looks_like_ctor_type = looks_like_type
                    || self.declared_type_names.contains(&name);
                if looks_like_type && self.check(&Token::Dot) {
                    // 变体名可为标识符或枚举关键字（None/Some/Ok/Err），后者是
                    // 关键字 token（如 `Msg.None`），此前只接受 Ident，使关键字变体
                    // 落入字段访问路径（被当作 `Msg` 的字段 → 静默错数据）。
                    let variant_kw: String = match self.peek_next() {
                        Some(Token::Ident(v)) => v.clone(),
                        Some(Token::None) => "None".to_string(),
                        Some(Token::Some) => "Some".to_string(),
                        Some(Token::Ok) => "Ok".to_string(),
                        Some(Token::Err) => "Err".to_string(),
                        _ => String::new(),
                    };
                    if !variant_kw.is_empty() {
                        let variant_looks_like_type =
                            variant_kw.chars().next().map(|c| c.is_uppercase()).unwrap_or(false);
                        // `Type.Method<T>` 形式更可能是泛型方法引用而非枚举变体，
                        // 交给 postfix 的泛型方法调用路径处理。
                        let followed_by_type_args =
                            matches!(self.peek_at(2), Some(Token::Lt));
                        // b151a：`Type.Member` 的大写成员此前一律当枚举变体构造，
                        // 使类/结构体上的大写静态方法调用（`Klass.Check(7)`）被解析成
                        // `VariantConst{enum_name:"Klass"}`：运行期值退化为 0，且载荷
                        // 走 `parse_expr` 而非 `parse_args`，命名实参直接语法错误。
                        // 仅对“本地已声明且确为枚举”的类型保留变体路径；本地声明的
                        // 非枚举类型（class/struct/interface/typealias）一律按静态方法
                        // 访问解析。枚举名但成员不属已知变体集合同样按静态方法处理
                        //（如枚举上的大写静态函数）。未本地声明（跨包导入）的名字无
                        // 从判定，保持原有启发式。
                        let local_enum = self.enum_names.contains(name.as_str());
                        let deny_variant = if local_enum {
                            self.enum_variants
                                .get(name.as_str())
                                .map_or(false, |vs| !vs.contains(&variant_kw))
                        } else {
                            self.declared_type_names.contains(&name)
                        };
                        if variant_looks_like_type && !followed_by_type_args && !deny_variant {
                            self.advance();
                            self.advance();
                            let variant = variant_kw;
                            let arg = if self.check(&Token::LParen) {
                                self.advance();
                                if self.check(&Token::RParen) {
                                    self.advance();
                                    None
                                } else {
                                    // 允许 Variant(e1) 或 Variant(e1, e2, ...) 解析为单 expr 或 Tuple
                                    let first = self.parse_expr()?;
                                    let e = if self.check(&Token::Comma) {
                                        let mut elements = vec![first];
                                        while self.check(&Token::Comma) {
                                            self.advance();
                                            elements.push(self.parse_expr()?);
                                        }
                                        Expr::Tuple(elements)
                                    } else {
                                        first
                                    };
                                    self.expect(Token::RParen)?;
                                    Some(Box::new(e))
                                }
                            } else {
                                None
                            };
                            return Ok(Expr::VariantConst {
                                enum_name: name,
                                variant_name: variant,
                                arg,
                                type_args: None,
                            });
                        }
                    }
                }
                // 解析可选类型实参 (如 identity<Int64> 或 Pair<Int64,String>)
                // 但 `a < UInt32.Max` 这类比较：`<` 后基础类型再跟 `.`，不能当作泛型实参
                let type_args = if matches!(self.peek(), Some(Token::Lt))
                    && !matches!(self.peek_at(2), Some(Token::Dot))
                    && self.has_generic_close()
                {
                    self.parse_opt_type_args()?
                } else {
                    None
                };
                // 检查是否是函数调用、构造函数调用或结构体初始化
                // 跨行的 `(` 视为新语句/元组起点，而不是上一行标识符的调用，避免
                // `var f = g\n(x, y) = ...` 把元组赋值吞成调用参数。
                match self.peek() {
                    Some(Token::LParen) if !self.newline_before_current() => {
                        self.advance();
                        let (args, named_args) = self.parse_args()?;
                        self.expect(Token::RParen)?;
                        // 首字母大写（或已声明类型名）视为构造函数调用，否则为普通函数调用
                        if looks_like_ctor_type {
                            Ok(Expr::ConstructorCall {
                                name,
                                type_args,
                                args,
                                named_args,
                            })
                        } else {
                            Ok(Expr::Call {
                                name,
                                type_args,
                                args,
                                named_args,
                            })
                        }
                    }
                    Some(Token::LBrace) if looks_like_ctor_type => {
                        // `TypeName<T...> { params => body }` 形式（如 VArray<Int64,$5>{i=>i}）
                        // 是带尾随闭包的构造调用，不是结构体字面量。
                        let is_lambda = matches!(self.peek_next(), Some(Token::FatArrow))
                            || (matches!(self.peek_next(), Some(Token::Ident(_)))
                                && matches!(self.peek_at(2), Some(Token::FatArrow)));
                        if is_lambda {
                            return Ok(Expr::ConstructorCall {
                                name,
                                type_args,
                                args: Vec::new(),
                                named_args: Vec::new(),
                            });
                        }
                        // 花括号内容不是字段初始化（如 `Column { stmt; stmt }`）时，
                        // 这是 `f { ... }` 尾随闭包调用而非结构体字面量。
                        if !self.looks_like_struct_init_body() {
                            return Ok(Expr::Var(name));
                        }
                        // 仅对类型名（首字母大写）解析为结构体初始化
                        self.advance();
                        let fields = self.parse_struct_fields()?;
                        self.expect(Token::RBrace)?;
                        Ok(Expr::StructInit {
                            name,
                            type_args,
                            fields,
                        })
                    }
                    _ => {
                        // w109a：泛型枚举带类型实参的变体构造 `GBox<Int64>.V(5)` /
                        // `GBox<Int64>.Empty`。此前类型实参解析后即被丢弃（折叠为
                        // `Var(name)`），枚举从不因构造点驱动单态化，其特化方法
                        // （`GBox$Int64.kind`）与泛型接口默认方法实现缺失 → 接口
                        // 静态类型上的派发 `resolve_class_method("GBox")` 找不到单态
                        // 方法而降为零值。改为保留类型实参并直接构造 `VariantConst`
                        // （与非泛型 `E.V(..)` 路径同形），使 monomorph 收集到
                        // `(E,[Int64])` 并生成 `E$Int64`。
                        if type_args.as_ref().map_or(false, |a| !a.is_empty())
                            && self.enum_names.contains(name.as_str())
                            && self.peek() == Some(&Token::Dot)
                        {
                            // 候选成员名（仅当确为本枚举变体才构造 VariantConst；
                            // 否则如 `ENUM<Int8>.SCheck(...)` 是泛型静态方法引用）。
                            let cand_variant: Option<String> = match self.peek_at(1) {
                                Some(Token::Ident(v)) => Some(v.clone()),
                                Some(Token::None) => Some("None".to_string()),
                                Some(Token::Some) => Some("Some".to_string()),
                                Some(Token::Ok) => Some("Ok".to_string()),
                                Some(Token::Err) => Some("Err".to_string()),
                                _ => None,
                            };
                            let is_known_variant = cand_variant
                                .as_ref()
                                .and_then(|v| self.enum_variants.get(name.as_str()).map(|s| s.contains(v)))
                                .unwrap_or(false);
                            // `E<Int64>.member<T>(..)` 是泛型静态方法引用，不当作变体。
                            let followed_by_type_args = matches!(self.peek_at(2), Some(Token::Lt));
                            if is_known_variant && !followed_by_type_args {
                                self.advance(); // '.'
                                let variant_name = match self.peek() {
                                    Some(Token::Ident(v)) => {
                                        let s = v.clone();
                                        self.advance();
                                        s
                                    }
                                    Some(Token::None) => {
                                        self.advance();
                                        "None".to_string()
                                    }
                                    Some(Token::Some) => {
                                        self.advance();
                                        "Some".to_string()
                                    }
                                    Some(Token::Ok) => {
                                        self.advance();
                                        "Ok".to_string()
                                    }
                                    Some(Token::Err) => {
                                        self.advance();
                                        "Err".to_string()
                                    }
                                    _ => unreachable!(),
                                };
                                let arg = if self.check(&Token::LParen) {
                                    self.advance();
                                    if self.check(&Token::RParen) {
                                        self.advance();
                                        None
                                    } else {
                                        let first = self.parse_expr()?;
                                        let e = if self.check(&Token::Comma) {
                                            let mut elements = vec![first];
                                            while self.check(&Token::Comma) {
                                                self.advance();
                                                elements.push(self.parse_expr()?);
                                            }
                                            Expr::Tuple(elements)
                                        } else {
                                            first
                                        };
                                        self.expect(Token::RParen)?;
                                        Some(Box::new(e))
                                    }
                                } else {
                                    None
                                };
                                return Ok(Expr::VariantConst {
                                    enum_name: name,
                                    variant_name,
                                    arg,
                                    type_args,
                                });
                            }
                        }
                        // `Type<T>.member` 是“类型限定访问”（如 `Option<C>.None`），
                        // `f<T> { ... }` 是“泛型函数的尾随闭包调用”（如
                        // `argThat<String> { x => ... }`）——两者都不是“泛型函数名作
                        // 值”，保留原有的折叠为 Var，让后续限定访问 / 尾随闭包逻辑按
                        // 既有方式处理（类型实参由下游另行处理）。仅当后面不是这两种
                        // 后缀附着形态时，才是真正的“泛型函数名作值”。
                        //
                        // 特例（w37a）：`Option<T>.None` 必须保留类型实参 T，否则
                        // Option 的元素类型丢失（如 `Option<(Int64,Int64,Int64)>.None`
                        // 无法判定 `x?[i] = v` 的元组不可变索引赋值）。折叠为
                        // `Call{name:"Option", type_args, args:[]}` 作为限定访问的
                        // object；语义层 `Field "None"` 分支据此得出 `Option<T>`。
                        // 代码生成对该 object 形态沿用既有的“字段回退”路径，产出
                        // None（tag=0），与改动前写法一致。
                        // w228a：`Option<T>.Some(v)` 与 `.None` 同理——保留类型实参，
                        // 否则载荷按实参推断（`Option<Int32>.Some(2)` → Option<Int64>），
                        // 与 `map` 结果的 Option<Int32> 比较恒不等。
                        if self.peek() == Some(&Token::Dot)
                            && name == "Option"
                            && (matches!(self.peek_at(1), Some(Token::None))
                                || matches!(self.peek_at(1), Some(Token::Ident(id)) if id == "Some"))
                        {
                            return Ok(match type_args {
                                Some(tas) if !tas.is_empty() => Expr::Call {
                                    name,
                                    type_args: Some(tas),
                                    args: Vec::new(),
                                    named_args: Vec::new(),
                                },
                                _ => Expr::Var(name),
                            });
                        }
                        if matches!(self.peek(), Some(Token::Dot) | Some(Token::LBrace)) {
                            // w71a（D4）：`Type<Args>.method<Params>(...)` 这类“以泛型类
                            // 前缀限定的泛型静态方法调用”（如 `Gen<Int64>.of<Int64>(7)`）。
                            // 此前类型实参 `<Args>` 被丢弃，调用只能落到泛型模板方法
                            // `Gen.of`（未特化，构造/读字段按错误宽度），静态工厂返回垃圾。
                            // 折叠为 `Call{name, type_args, args:[]}` 作 object 以保留
                            // 类前缀实参，供 CHIR lowering 解析到单态化类 `Gen$Int64.of`。
                            // 仅在 `.<member><` 形态下启用，避免影响 `Type<Args>.Variant`
                            // 枚举变体与 `Option<Args>.None`（后者已在上方特判）。
                            if self.peek() == Some(&Token::Dot)
                                && matches!(self.peek_at(1), Some(Token::Ident(_)))
                                && {
                                    // w73b（项 3）：除 `.member<...>` 外，`.member(`（方法名
                                    // 后直接左括号、无显式类型实参）也须折叠。b151a：
                                    // 大写方法名同样折叠（`Sub<Int32>.Verify(...)`），
                                    // 否则类前缀的类型实参被丢弃、访问退化为 Var；枚举
                                    // 前缀的变体构造（`Box2<Int64>.Has(3)`）仍由外层
                                    // enum_names 判定排除在外。
                                    matches!(self.peek_at(2), Some(Token::Lt))
                                        || (matches!(self.peek_at(2), Some(Token::LParen))
                                            && !self.enum_names.contains(name.as_str()))
                                }
                                && (!self.enum_names.contains(name.as_str())
                                    // w114a：枚举前缀上的显式泛型静态方法调用
                                    // （`E<Int64>.of<String>(...)`）也必须保留类前缀实参。
                                    // 枚举限定访问的歧义只存在于变体形态（大写成员、无
                                    // `<`），`.member<` 必为泛型方法调用。
                                    || matches!(self.peek_at(2), Some(Token::Lt)))
                            {
                                if let Some(tas) = type_args.clone() {
                                    if !tas.is_empty() {
                                        return Ok(Expr::Call {
                                            name,
                                            type_args: Some(tas),
                                            args: Vec::new(),
                                            named_args: Vec::new(),
                                        });
                                    }
                                }
                            }
                            // b154：`Type<Args>.member`（非方法调用形态，如
                            // `LinearGraphGenerator<V,E>.START_VERTEX`）此前丢弃类型实参
                            // 退化为 Var，使 6.1.2.7(4) 的“必须提供类型实参”检查误判
                            // 非法。含显式类型实参时保留为 GenericFunctionRef：代码生成对
                            // 其按 Var 等价处理（不改变既有行为），而检查可据此识别
                            // 类型实参已提供。
                            // 仅排除枚举前缀与内建 Option/Result：本文件未知
                            // （可能是跨文件声明的泛型类）时仍保留类型实参，flat 构建
                            // 下类声明与本文件相分离，不能依赖 declared_type_names。
                            if self.peek() == Some(&Token::Dot)
                                && !self.enum_names.contains(&name)
                                && name != "Option"
                                && name != "Result"
                            {
                                if let Some(tas) = type_args.clone() {
                                    if !tas.is_empty() {
                                        return Ok(Expr::GenericFunctionRef {
                                            name,
                                            type_args: tas,
                                        });
                                    }
                                }
                            }
                            Ok(Expr::Var(name))
                        } else {
                            Ok(fold_func_value_ref(name, type_args))
                        }
                    }
                }
            }
            Some(Token::LParen) => {
                // 检查是否是 Lambda: (x: T, ...): R { body } 或 (): R { body }
                // 当前 token 是 (，已被 advance() 消费
                if self.peek() == Some(&Token::RParen) {
                    // (): R { body } 或空元组
                    self.advance(); // consume )
                    if self.check(&Token::Colon) {
                        return self.parse_lambda_rest(vec![], vec![]);
                    }
                    // () 空元组
                    return Ok(Expr::Tuple(vec![]));
                }
                // 检查是否是 (ident : 开头的 Lambda；当前已消费 (，用 peek/peek_at(1) 看括号内
                // 支持两种形式: ( params ): R { body } 与 ( params ) => body（params 后直接 => 无 )）
                if matches!(self.peek(), Some(Token::Ident(_)) | Some(Token::Underscore))
                    && matches!(self.peek_at(1), Some(Token::Colon))
                {
                    let (params, param_annotated) = self.parse_lambda_params()?;
                    if self.check(&Token::FatArrow) {
                        // ( params ) => body — params 后直接 =>，无 )
                        self.advance();
                        self.expect(Token::LBrace)?;
                        let body = self.parse_lambda_body()?;
                        return Ok(Expr::Lambda {
                            params,
                            param_annotated,
                            return_type: None,
                            body: Box::new(body),
                            parenthesized: false,
                        });
                    }
                    self.expect(Token::RParen)?;
                    return self.parse_lambda_rest(params, param_annotated);
                }
                // 解析第一个表达式（括号内允许 `_` 通配符，用于元组解构赋值 (_, a) = ...）
                let prev_wildcard = self.allow_wildcard_expr;
                self.allow_wildcard_expr = true;
                let first_result = self.parse_expr();
                let first = match first_result {
                    Ok(e) => e,
                    Err(e) => {
                        self.allow_wildcard_expr = prev_wildcard;
                        return Err(e);
                    }
                };
                self.allow_wildcard_expr = prev_wildcard;
                if self.check(&Token::Comma) {
                    // 这是元组字面量 (a, b, ...)
                    self.advance();
                    let mut elements = vec![first];
                    if !self.check(&Token::RParen) {
                        loop {
                            let prev_wildcard = self.allow_wildcard_expr;
                            self.allow_wildcard_expr = true;
                            let elem = self.parse_expr();
                            self.allow_wildcard_expr = prev_wildcard;
                            elements.push(elem?);
                            if !self.check(&Token::Comma) {
                                break;
                            }
                            self.advance();
                            // 允许尾随逗号：(a, b,)
                            if self.check(&Token::RParen) {
                                break;
                            }
                        }
                    }
                    self.expect(Token::RParen)?;
                    Ok(Expr::Tuple(elements))
                } else {
                    // 括号中的赋值表达式：(x = v)、(x += v) —— 结果类型为 Unit
                    let assign_bin = match self.peek() {
                        Some(Token::Assign) => Some(None),
                        Some(Token::PlusEq) => Some(Some(BinOp::Add)),
                        Some(Token::MinusEq) => Some(Some(BinOp::Sub)),
                        Some(Token::StarEq) => Some(Some(BinOp::Mul)),
                        Some(Token::SlashEq) => Some(Some(BinOp::Div)),
                        Some(Token::PercentEq) => Some(Some(BinOp::Mod)),
                        Some(Token::ShlEq) => Some(Some(BinOp::Shl)),
                        Some(Token::ShrEq) => Some(Some(BinOp::Shr)),
                        Some(Token::AndEq) => Some(Some(BinOp::BitAnd)),
                        Some(Token::PipeEq) => Some(Some(BinOp::BitOr)),
                        Some(Token::CaretEq) => Some(Some(BinOp::BitXor)),
                        Some(Token::StarStarEq) => Some(Some(BinOp::Pow)),
                        Some(Token::OrOrEq) => Some(Some(BinOp::LogicalOr)),
                        Some(Token::AndAndEq) => Some(Some(BinOp::LogicalAnd)),
                        _ => None,
                    };
                    if let Some(bin_op) = assign_bin {
                        self.advance();
                        let rhs = self.parse_expr()?;
                        let target = self.expr_to_assign_target(first)?;
                        self.expect(Token::RParen)?;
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
                        return Ok(Expr::Block(stmts, None));
                    }
                    // 普通括号表达式
                    self.expect(Token::RParen)?;
                    Ok(mark_paren_lambda(first))
                }
            }
            Some(Token::LBrace) => {
                // { => body } — 无参 lambda 简写
                if self.check(&Token::FatArrow) {
                    self.advance(); // consume =>
                    let body = self.parse_lambda_body()?;
                    return Ok(Expr::Lambda {
                        params: vec![],
                        param_annotated: vec![],
                        return_type: None,
                        body: Box::new(body),
                            parenthesized: false,
                    });
                }
                // 检查是否是 Lambda: { x: T => body } 或 { x => body }（单参无类型）或 { a, b => body }（多参无类型）
                // 也支持 { _: T, x: T => body }（第一个参数为通配符）
                // 注意：当前 { 已被 advance() 消费，用 peek() 看第一个 token，peek_at(1) 看第二个；仅当第二个 token 为 : , 或 => 时才按 lambda 解析，否则按块解析
                let second = self.peek_at(1).cloned();
                let is_lambda =
                    crate::parser::is_binding_ident_token(self.peek())
                        && matches!(
                            &second,
                            Some(Token::Colon) | Some(Token::Comma) | Some(Token::FatArrow)
                        );
                if is_lambda {
                    if matches!(&second, Some(Token::Colon)) {
                        // Lambda { x: T, y: T => body }；{ 已消费，解析参数
                        let (params, param_annotated) = self.parse_lambda_params()?;
                        self.expect(Token::FatArrow)?;
                        let body = self.parse_lambda_body()?;
                        return Ok(Expr::Lambda {
                            params,
                            param_annotated,
                            return_type: None,
                            body: Box::new(body),
                            parenthesized: false,
                        });
                    } else if matches!(&second, Some(Token::Comma)) {
                        // 多参无类型 Lambda { a, b, c => body }
                        let mut params = Vec::new();
                        let mut annotated = Vec::new();
                        loop {
                            // w88d(D3)：多参无类型 λ 形参名允许上下文关键字。
                            let name = match self.advance_ident() {
                                Some(n) => n,
                                None => {
                                    return match self.peek().cloned() {
                                        Some(tok) => self.bail(ParseError::UnexpectedToken(
                                            tok,
                                            "参数名".to_string(),
                                        )),
                                        None => self.bail(ParseError::UnexpectedEof),
                                    }
                                }
                            };
                            // 参数可带类型注解：{ a, b: Int32 => ... }
                            let ty = if self.check(&Token::Colon) {
                                self.advance();
                                annotated.push(true);
                                self.parse_type()?
                            } else {
                                annotated.push(false);
                                Type::Int64 // 默认使用 Int64
                            };
                            params.push((name, ty));
                            if self.check(&Token::FatArrow) {
                                self.advance();
                                break;
                            }
                            if !self.check(&Token::Comma) {
                                return self.bail(ParseError::UnexpectedToken(
                                    self.peek().cloned().unwrap_or(Token::Comma),
                                    "`,` 或 `=>`".to_string(),
                                ));
                            }
                            self.advance();
                        }
                        let body = self.parse_lambda_body()?;
                        return Ok(Expr::Lambda {
                            params,
                            param_annotated: annotated,
                            return_type: None,
                            body: Box::new(body),
                            parenthesized: false,
                        });
                    } else if matches!(&second, Some(Token::FatArrow)) {
                        // 单参无类型 Lambda { name => body }
                        let name = self.advance_ident().expect("Ident");
                        self.advance(); // consume =>
                        let body = self.parse_lambda_body()?;
                        return Ok(Expr::Lambda {
                            params: vec![(name, Type::Int64)], // 默认使用 Int64
                            param_annotated: vec![false],
                            return_type: None,
                            body: Box::new(body),
                            parenthesized: false,
                        });
                    }
                }
                // 块表达式 { stmt; stmt; expr? }
                let stmts = self.parse_stmts()?;
                self.expect(Token::RBrace)?;
                let (stmts, result) = if let Some(Stmt::Expr(e)) = stmts.last() {
                    let len = stmts.len();
                    if len == 1 {
                        (Vec::new(), Some(Box::new(e.clone())))
                    } else {
                        (stmts[..len - 1].to_vec(), Some(Box::new(e.clone())))
                    }
                } else {
                    (stmts, None)
                };
                Ok(Expr::Block(stmts, result))
            }
            // P2.7: Array<T>(size, init) 或 Array<T>(size, repeat: value) 动态数组构造
            // 也支持 Array(size, repeat: value) 类型推断形式
            Some(Token::TypeArray) => {
                let elem_type = if self.check(&Token::Lt) {
                    self.advance();
                    let ty = self.parse_type()?;
                    self.expect(Token::Gt)?;
                    Some(ty)
                } else {
                    None
                };
                self.expect(Token::LParen)?;
                let (args, named_args) = self.parse_args()?;
                self.expect(Token::RParen)?;
                Ok(Expr::ConstructorCall {
                    name: "Array".to_string(),
                    type_args: elem_type.map(|t| vec![t]),
                    args,
                    named_args,
                })
            }
            // P6: VArray<T, N>(...) 值类型定长数组构造 — 兼容优先降级为 Array<T>(N, init)
            // N 为编译期常量（如 `4`、`$0`、`$10000`），支持 `repeat:` 命名参数
            Some(Token::TypeVArray) => {
                let mut elem_len: Option<(Option<Type>, i64)> = None;
                if self.check(&Token::Lt) {
                    self.advance();
                    let elem_ty = self.parse_type()?;
                    self.expect(Token::Comma)?;
                    let len = self.parse_varray_len()?.unwrap_or(0);
                    if self.check(&Token::Gt) {
                        self.advance();
                    } else if self.check(&Token::Shr) {
                        self.advance();
                        self.pushback = Some(Token::Gt);
                    } else {
                        return self.bail(ParseError::UnexpectedToken(
                            self.peek().cloned().unwrap_or(Token::Gt),
                            "`>`".to_string(),
                        ));
                    }
                    elem_len = Some((Some(elem_ty), len));
                }
                // `VArray<T, $N> { i => ... }`：尾随闭包初始化，等价于 Array(N) { i => ... }
                let is_trailing_lambda = self.check(&Token::LBrace)
                    && (matches!(self.peek_next(), Some(Token::FatArrow))
                        || (matches!(self.peek_next(), Some(Token::Ident(_)))
                            && matches!(
                                self.peek_at(2),
                                Some(Token::FatArrow | Token::Colon | Token::Comma)
                            )));
                if is_trailing_lambda {
                    let (elem_ty, len) = elem_len.unwrap_or((None, 0));
                    return Ok(Expr::ConstructorCall {
                        name: "Array".to_string(),
                        type_args: elem_ty.map(|t| vec![t]),
                        args: vec![Expr::Integer(len)],
                        named_args: vec![],
                    });
                }
                self.expect(Token::LParen)?;
                let (mut args, named_args) = self.parse_args()?;
                self.expect(Token::RParen)?;
                let mut init: Option<Expr> = None;
                for (n, e) in named_args {
                    if n == "repeat" {
                        init = Some(e);
                    }
                }
                // 兼容：若无可识别的 repeat 命名参数，退化为使用最后一个位置参数作为初值
                let init = init.or_else(|| args.pop()).unwrap_or(Expr::Integer(0));
                let (elem_ty, len) = elem_len.unwrap_or((None, 0));
                Ok(Expr::ConstructorCall {
                    name: "Array".to_string(),
                    type_args: elem_ty.map(|t| vec![t]),
                    args: vec![Expr::Integer(len), init],
                    named_args: vec![],
                })
            }
            // Range<T>(...) / Range(...) 构造表达式 — 兼容降级为同名构造调用
            Some(Token::TypeRange) => {
                let type_args = if self.check(&Token::Lt) {
                    self.advance();
                    let mut tys = vec![self.parse_type()?];
                    while self.check(&Token::Comma) {
                        self.advance();
                        tys.push(self.parse_type()?);
                    }
                    if self.check(&Token::Gt) {
                        self.advance();
                    } else if self.check(&Token::Shr) {
                        self.advance();
                        self.pushback = Some(Token::Gt);
                    } else {
                        return self.bail(ParseError::UnexpectedToken(
                            self.peek().cloned().unwrap_or(Token::Gt),
                            "`>`".to_string(),
                        ));
                    }
                    Some(tys)
                } else {
                    None
                };
                self.expect(Token::LParen)?;
                let (args, named_args) = self.parse_args()?;
                self.expect(Token::RParen)?;
                Ok(Expr::ConstructorCall {
                    name: "Range".to_string(),
                    type_args,
                    args,
                    named_args,
                })
            }
            Some(Token::LBracket) => {
                // 数组字面量 [1, 2, 3]；w239a：cjc 允许尾逗号 `[1, 2, 3,]`。
                let mut elements = Vec::new();
                while !self.check(&Token::RBracket) {
                    elements.push(self.parse_expr()?);
                    if self.check(&Token::Comma) {
                        self.advance();
                    } else {
                        break;
                    }
                }
                self.expect(Token::RBracket)?;
                Ok(Expr::Array(elements))
            }
            Some(Token::If) => {
                // cjc 兼容: if (let pattern <- expr) 或 if let pattern = expr
                let is_paren_let =
                    self.check(&Token::LParen) && matches!(self.peek_next(), Some(Token::Let));
                // w239a：布尔项可位于 let 项之前（`if (a && let Some(x) <- e)`）。
                let is_paren_chain = self.check(&Token::LParen) && self.paren_cond_has_let_pattern();
                let is_let = self.check(&Token::Let);
                if is_paren_let || is_paren_chain {
                    // w214a/w239a：cjc 允许 `if (let p <- e && let q <- f || g > 1)` 与
                    // `if (g && let p <- e)` 形态——条件由若干 let 模式项与布尔项按
                    // && / || 组合。先收集条件项，再在解析完 then/else 块后脱糖为
                    // 嵌套 IfLet/If。
                    let terms = self.parse_cond_terms()?;
                    self.expect(Token::LBrace)?;
                    let then_stmts = self.parse_stmts()?;
                    // P3: 将所有语句包装为 Block 表达式，保留副作用
                    let then_expr = {
                        let (block_stmts, block_result) = if then_stmts.is_empty() {
                            (Vec::new(), None)
                        } else if let Some(Stmt::Expr(e)) = then_stmts.last() {
                            let result_expr = Box::new(e.clone());
                            (
                                then_stmts[..then_stmts.len() - 1].to_vec(),
                                Some(result_expr),
                            )
                        } else {
                            (then_stmts.clone(), None)
                        };
                        Box::new(Expr::Block(block_stmts, block_result))
                    };
                    self.expect(Token::RBrace)?;
                    let else_branch = if self.check(&Token::Else) {
                        self.advance();
                        // P1.1: 支持 else if 链式语法
                        if self.check(&Token::If) {
                            let else_if_expr = self.parse_expr()?;
                            Some(Box::new(else_if_expr))
                        } else {
                            self.expect(Token::LBrace)?;
                            let else_stmts = self.parse_stmts()?;
                            let else_expr = {
                                let (block_stmts, block_result) = if else_stmts.is_empty() {
                                    (Vec::new(), None)
                                } else if let Some(Stmt::Expr(e)) = else_stmts.last() {
                                    let result_expr = Box::new(e.clone());
                                    (
                                        else_stmts[..else_stmts.len() - 1].to_vec(),
                                        Some(result_expr),
                                    )
                                } else {
                                    (else_stmts.clone(), None)
                                };
                                Some(Box::new(Expr::Block(block_stmts, block_result)))
                            };
                            self.expect(Token::RBrace)?;
                            else_expr
                        }
                    } else {
                        None
                    };
                    Ok(Self::build_if_let_chain(&terms, then_expr, else_branch))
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
                    // 使用受限表达式解析，避免 { 被误认为结构体初始化
                    // 非括号 if-let 主体后 `{` 是 then 体，禁止尾随 lambda
                    let saved_no_lambda = self.no_trailing_lambda;
                    self.no_trailing_lambda = true;
                    let subject = self.parse_match_subject();
                    self.no_trailing_lambda = saved_no_lambda;
                    let expr = Box::new(subject?);
                    self.expect(Token::LBrace)?;
                    let then_stmts = self.parse_stmts()?;
                    // P3: 将所有语句包装为 Block 表达式，保留副作用
                    let then_expr = {
                        let (block_stmts, block_result) = if then_stmts.is_empty() {
                            (Vec::new(), None)
                        } else if let Some(Stmt::Expr(e)) = then_stmts.last() {
                            let result_expr = Box::new(e.clone());
                            (
                                then_stmts[..then_stmts.len() - 1].to_vec(),
                                Some(result_expr),
                            )
                        } else {
                            (then_stmts.clone(), None)
                        };
                        Box::new(Expr::Block(block_stmts, block_result))
                    };
                    self.expect(Token::RBrace)?;
                    let else_branch = if self.check(&Token::Else) {
                        self.advance();
                        // P1.1: 支持 else if 链式语法
                        if self.check(&Token::If) {
                            let else_if_expr = self.parse_expr()?;
                            Some(Box::new(else_if_expr))
                        } else {
                            self.expect(Token::LBrace)?;
                            let else_stmts = self.parse_stmts()?;
                            let else_expr = {
                                let (block_stmts, block_result) = if else_stmts.is_empty() {
                                    (Vec::new(), None)
                                } else if let Some(Stmt::Expr(e)) = else_stmts.last() {
                                    let result_expr = Box::new(e.clone());
                                    (
                                        else_stmts[..else_stmts.len() - 1].to_vec(),
                                        Some(result_expr),
                                    )
                                } else {
                                    (else_stmts.clone(), None)
                                };
                                Some(Box::new(Expr::Block(block_stmts, block_result)))
                            };
                            self.expect(Token::RBrace)?;
                            else_expr
                        }
                    } else {
                        None
                    };
                    Ok(Expr::IfLet {
                        pattern,
                        expr,
                        then_branch: then_expr,
                        else_branch,
                    })
                } else {
                    // G 类（4.3(3)）：if 条件必须用括号包裹，裸条件 `if cond {` 为编译错误。
                    self.expect(Token::LParen)?;
                    let cond = self.parse_expr()?;
                    self.expect(Token::RParen)?;
                    self.expect(Token::LBrace)?;
                    let then_stmts = self.parse_stmts()?;
                    // 将 if 块体包装为 Expr::Block，保留所有语句（含 return/let 等）
                    let then_branch = Self::stmts_to_block_expr(then_stmts);
                    self.expect(Token::RBrace)?;

                    let else_branch = if self.check(&Token::Else) {
                        self.advance();
                        // P1.1: 支持 else if 链式语法
                        if self.check(&Token::If) {
                            // else if → 递归解析 if 表达式作为 else 分支
                            let else_if_expr = self.parse_expr()?;
                            Some(Box::new(else_if_expr))
                        } else {
                            self.expect(Token::LBrace)?;
                            let else_stmts = self.parse_stmts()?;
                            let else_expr = Self::stmts_to_block_expr(else_stmts);
                            self.expect(Token::RBrace)?;
                            Some(else_expr)
                        }
                    } else {
                        None
                    };

                    Ok(Expr::If {
                        cond: Box::new(cond),
                        then_branch,
                        else_branch,
                    })
                }
            }
            Some(Token::Match) => {
                // 支持 match (x) {、match x {、match { 三种语法 (cjc 兼容)
                let has_paren = self.check(&Token::LParen);
                if has_paren {
                    self.advance();
                }
                let expr = if has_paren {
                    // 括号内是完整表达式上下文，`{` 不会被误认为 match 体，
                    // 因此用 parse_expr 支持 `match (i % 4)` 等二元表达式主体。
                    Box::new(self.parse_expr()?)
                } else if self.check(&Token::LBrace) && self.peek_at(1) != Some(&Token::RBrace)
                {
                    // match { case ... } 无主体，视为 match (()) { ... }
                    // 但 match {} 不是有效的无主体语法（空块应该是主体）
                    Box::new(Expr::Block(vec![], None))
                } else if has_paren {
                    // match (完整表达式) { ... }：括号内是普通表达式（可含运算符）
                    Box::new(self.parse_expr()?)
                } else {
                    // 非括号主体后紧跟 `{` 是 match 体，禁止把尾随 `{` 当作 lambda
                    let saved_no_lambda = self.no_trailing_lambda;
                    self.no_trailing_lambda = true;
                    let subject = self.parse_match_subject();
                    self.no_trailing_lambda = saved_no_lambda;
                    Box::new(subject?)
                };
                if has_paren {
                    self.expect(Token::RParen)?;
                }
                self.expect(Token::LBrace)?;
                let arms = self.parse_match_arms(&expr)?;
                self.expect(Token::RBrace)?;
                Ok(Expr::Match { expr, arms })
            }
            // P5.1: spawn { block } — 单线程桩实现
            // w214a：仓颉文档写法 `spawn { => ... }` 的 `{ ... }` 是无参 λ 字面量，
            // `=>` 是 λ 参数分隔符。此前按普通语句块解析，遇到 `=>` 报
            // "意外的 token: FatArrow"（concurrency 文档 6 个示例无法编译）。
            Some(Token::Spawn) => {
                self.expect(Token::LBrace)?;
                if self.check(&Token::FatArrow) {
                    self.advance();
                }
                let body = self.parse_stmts()?;
                self.expect(Token::RBrace)?;
                Ok(Expr::Spawn { body })
            }
            // P5.2: synchronized(lock) { block } — 单线程桩实现
            Some(Token::Synchronized) => {
                self.expect(Token::LParen)?;
                let lock = self.parse_expr()?;
                self.expect(Token::RParen)?;
                self.expect(Token::LBrace)?;
                let body = self.parse_stmts()?;
                self.expect(Token::RBrace)?;
                Ok(Expr::Synchronized {
                    lock: Box::new(lock),
                    body,
                })
            }
            // unsafe { block } 作为表达式（如 write(unsafe { v.rawData() })），用 Block 包一层 Stmt::UnsafeBlock
            Some(Token::Unsafe) => {
                self.expect(Token::LBrace)?;
                let body = self.parse_stmts()?;
                self.expect(Token::RBrace)?;
                Ok(Expr::Block(
                    vec![crate::ast::Stmt::UnsafeBlock { body }],
                    None,
                ))
            }
            // 允许某些关键字作为变量名引用（如 `loop` 被用作变量名时）
            Some(Token::Loop) => Ok(Expr::Var("loop".to_string())),
            Some(tok) => self.bail_at(
                ParseError::UnexpectedToken(tok, "表达式".to_string()),
                self.at_prev(),
            ),
            None => self.bail_at(ParseError::UnexpectedEof, self.at_prev()),
        }
    }

    /// 解析结构体字段初始化
    pub(crate) fn parse_struct_fields(&mut self) -> Result<Vec<(String, Expr)>, ParseErrorAt> {
        let mut fields = Vec::new();
        if self.check(&Token::RBrace) {
            return Ok(fields);
        }

        eprintln!(
            "DEBUG parse_struct_fields: current token = {:?}",
            self.peek()
        );
        loop {
            let name = match self.advance() {
                Some(Token::Ident(name)) => name,
                Some(tok) => {
                    eprintln!(
                        "DEBUG parse_struct_fields: unexpected token {:?} at position",
                        tok
                    );
                    return self.bail(ParseError::UnexpectedToken(tok, "字段名".to_string()));
                }
                None => return self.bail(ParseError::UnexpectedEof),
            };
            if self.check(&Token::Colon) {
                self.advance();
            } else if self.check(&Token::Assign) {
                self.advance();
            } else {
                return self.bail(ParseError::UnexpectedToken(
                    self.peek().cloned().unwrap_or(Token::Colon),
                    "`:` 或 `=`".to_string(),
                ));
            }
            let value = self.parse_expr()?;
            fields.push((name, value));

            if !self.check(&Token::Comma) {
                break;
            }
            self.advance();
        }

        Ok(fields)
    }

    /// 解析 Lambda 参数列表: x: T, y: T 或 x: T = default 或 name = expr（类型推断）
    pub(crate) fn parse_lambda_params(
        &mut self,
    ) -> Result<(Vec<(String, Type)>, Vec<bool>), ParseErrorAt> {
        let mut params = Vec::new();
        let mut annotated = Vec::new();

        loop {
            // w88d(D3)：λ 形参名允许上下文关键字（cjc 1.0.5 实测
            // `{ open: Int64 => open }` 合法）。经 advance_ident 统一接受。
            let name = match self.advance_ident() {
                Some(name) => name,
                None => {
                    return match self.peek().cloned() {
                        Some(tok) => self.bail(ParseError::UnexpectedToken(tok, "参数名".to_string())),
                        None => self.bail(ParseError::UnexpectedEof),
                    }
                }
            };
            let ty = if self.check(&Token::Colon) {
                self.advance();
                annotated.push(true);
                self.parse_type()?
            } else if self.check(&Token::Assign) {
                // name = default：跳过默认值，类型推断
                self.advance();
                let _ = self.parse_expr()?;
                annotated.push(false);
                Type::Int64 // 默认使用 Int64
            } else if self.check(&Token::FatArrow) {
                // 单参无类型 lambda: { name => body }，不消费 =>
                params.push((name, Type::Int64)); // 默认使用 Int64
                annotated.push(false);
                break;
            } else {
                return self.bail(ParseError::UnexpectedToken(
                    self.peek().cloned().unwrap_or(Token::Colon),
                    "`:` 或 `=`".to_string(),
                ));
            };
            params.push((name, ty));

            if !self.check(&Token::Comma) {
                break;
            }
            self.advance();
        }

        Ok((params, annotated))
    }

    /// 解析 Lambda body（含结束的 `}`）并转为 Expr。
    /// 调用前必须已消费 `=>` 和开头的 `{`；始终使用 parse_stmts 支持多语句体（if/for/while 等开头）。
    pub(crate) fn parse_lambda_body(&mut self) -> Result<Expr, ParseErrorAt> {
        let stmts = self.parse_stmts()?;
        self.expect(Token::RBrace)?;
        let body = if let Some(Stmt::Expr(e)) = stmts.last() {
            let len = stmts.len();
            if len == 1 {
                e.clone()
            } else {
                Expr::Block(stmts[..len - 1].to_vec(), Some(Box::new(e.clone())))
            }
        } else {
            Expr::Block(stmts, None)
        };
        Ok(body)
    }

    /// 解析 Lambda 表达式的剩余部分: : ReturnType { body }
    pub(crate) fn parse_lambda_rest(
        &mut self,
        params: Vec<(String, Type)>,
        param_annotated: Vec<bool>,
    ) -> Result<Expr, ParseErrorAt> {
        if self.check(&Token::Colon) {
            self.advance();
        } else {
            return self.bail(ParseError::UnexpectedToken(
                self.peek().cloned().unwrap_or(Token::Colon),
                "`:` (返回类型)".to_string(),
            ));
        }
        let return_type = Some(self.parse_type()?);
        self.expect(Token::LBrace)?;
        let stmts = self.parse_stmts()?;
        self.expect(Token::RBrace)?;
        let body = if let Some(Stmt::Expr(e)) = stmts.last() {
            let len = stmts.len();
            if len == 1 {
                e.clone()
            } else {
                Expr::Block(stmts[..len - 1].to_vec(), Some(Box::new(e.clone())))
            }
        } else {
            Expr::Block(stmts, None)
        };
        Ok(Expr::Lambda {
            params,
            param_annotated,
            return_type,
            body: Box::new(body),
                            parenthesized: false,
        })
    }

    /// 解析函数调用参数（支持位置参数和命名参数 name!: value）
    pub(crate) fn parse_args(&mut self) -> Result<(Vec<Expr>, Vec<(String, Expr)>), ParseErrorAt> {
        let mut args = Vec::new();
        let mut named_args = Vec::new();
        if self.check(&Token::RParen) {
            return Ok((args, named_args));
        }
        // 3.2.3.1 / 2.1.9(4)：实参列表中命名实参之后不能再出现位置实参
        // （官方 05_03_01 a02/a04/a05 系列负例：`f(b: 6, 12)`）。
        let mut seen_named_arg = false;

        loop {
            // 允许尾随逗号：f(a, b,)
            if self.check(&Token::RParen) {
                break;
            }
            // C 互操作：inout 实参修饰符（13.1.2.3）。保留为 Expr::Inout 以便语义
            // 分析校验“仅能用于 CFunc 调用”“VArray/CPointer 形参须 inout”等规则。
            let mut has_inout = false;
            if self.check(&Token::Inout) {
                self.advance();
                has_inout = true;
            }
            // P2.9: 命名参数 name!: value 或 name: value (cjc 兼容)
            if let Some(Token::Ident(_)) = self.peek() {
                let next = self.peek_at(1).cloned();
                let is_named_bang = matches!(next, Some(Token::Bang))
                    && matches!(self.peek_at(2), Some(Token::Colon));
                let is_named_colon = matches!(next, Some(Token::Colon));
                if is_named_bang {
                    let name = match self.advance() {
                        Some(Token::Ident(n)) => n,
                        _ => unreachable!(),
                    };
                    // 3.2.3.1：同一实参列表中命名实参名不能重复
                    // （官方 05_01_02_01 a04_04 负例 `f(b:12,b:6)`）。
                    if !self.allow_wildcard_expr && named_args.iter().any(|(n, _)| n == &name) {
                        return self.bail(ParseError::UnexpectedToken(
                            Token::Ident(name.clone()),
                            "命名实参重复（3.2.3.1）".to_string(),
                        ));
                    }
                    self.advance(); // skip !
                    self.advance(); // skip :
                    let value = self.parse_expr()?;
                    named_args.push((name, value));
                    seen_named_arg = true;
                    if !self.check(&Token::Comma) {
                        break;
                    }
                    self.advance();
                    continue;
                }
                if is_named_colon {
                    let name = match self.advance() {
                        Some(Token::Ident(n)) => n,
                        _ => unreachable!(),
                    };
                    // 3.2.3.1：同一实参列表中命名实参名不能重复。
                    if !self.allow_wildcard_expr && named_args.iter().any(|(n, _)| n == &name) {
                        return self.bail(ParseError::UnexpectedToken(
                            Token::Ident(name.clone()),
                            "命名实参重复（3.2.3.1）".to_string(),
                        ));
                    }
                    self.advance(); // skip :
                    let value = self.parse_expr()?;
                    named_args.push((name, value));
                    seen_named_arg = true;
                    if !self.check(&Token::Comma) {
                        break;
                    }
                    self.advance();
                    continue;
                }
                // 宏 DSL 实参（如 @PowerAssert 内的 materializeInt(b = 2)）：
                // 仅在解析宏实参期间允许 `name = value` 形式
                if self.allow_wildcard_expr && matches!(next, Some(Token::Assign)) {
                    let name = match self.advance() {
                        Some(Token::Ident(n)) => n,
                        _ => unreachable!(),
                    };
                    self.advance(); // skip =
                    let value = self.parse_expr()?;
                    named_args.push((name, value));
                    if !self.check(&Token::Comma) {
                        break;
                    }
                    self.advance();
                    continue;
                }
            }
            if seen_named_arg && !self.allow_wildcard_expr {
                return self.bail(ParseError::UnexpectedToken(
                    self.peek().cloned().unwrap_or(Token::RParen),
                    "位置实参不能出现在命名实参之后（3.2.3.1）".to_string(),
                ));
            }
            let mut positional = self.parse_expr()?;
            if has_inout {
                positional = Expr::Inout(Box::new(positional));
            }
            args.push(positional);
            if !self.check(&Token::Comma) {
                break;
            }
            self.advance();
        }

        Ok((args, named_args))
    }

    /// 解析 match 的主题表达式 (不包括结构体初始化)
    pub(crate) fn parse_match_subject(&mut self) -> Result<Expr, ParseErrorAt> {
        // 一元前缀：match (!x)、match (-x)
        if matches!(
            self.peek(),
            Some(Token::Bang) | Some(Token::Minus) | Some(Token::Tilde)
        ) {
            let e = self.parse_unary()?;
            return self.parse_postfix_from_expr(e);
        }
        // 只解析简单表达式: 变量、字面量、函数调用、字段访问等
        // 不解析结构体初始化 (因为 { 会被误认为 match body)
        let mut expr = match self.advance() {
            Some(Token::Integer(n)) => {
                if n < 0 {
                    if let Some(v) = self.prev_integer_overflow(None) {
                        Expr::IntegerOverflow(v, None)
                    } else {
                        Expr::Integer(n)
                    }
                } else {
                    Expr::Integer(n)
                }
            }
            Some(Token::IntegerRadix(n)) => Expr::Integer(n),
            Some(Token::IntegerSuffixed((n, suf))) => {
                if !suf.is_unsigned() && n < 0 {
                    if let Some(v) = self.prev_integer_overflow(Some(suf)) {
                        Expr::IntegerOverflow(v, Some(suf))
                    } else {
                        Expr::IntegerSuffixed(n, suf)
                    }
                } else {
                    Expr::IntegerSuffixed(n, suf)
                }
            }
            Some(Token::Float(f)) => Expr::Float(f),
            Some(Token::Float64Suffix(f)) => Expr::FloatSuffixed(f, FloatSuffix::F64),
            Some(Token::Float32(f)) => {
                if self.prev_float_suffix() == Some(FloatSuffix::F16) {
                    Expr::FloatSuffixed(f as f64, FloatSuffix::F16)
                } else {
                    Expr::Float32(f)
                }
            }
            Some(Token::This) => match self.receiver_name.clone() {
                Some(n) => Expr::Var(n),
                None => Expr::Var("this".to_string()),
            },
            // cjc: super.field 作为 match 主题
            Some(Token::Super) => Expr::Var("super".to_string()),
            Some(Token::True) => Expr::Bool(true),
            Some(Token::False) => Expr::Bool(false),
            Some(Token::StringLit(s)) | Some(Token::BacktickStringLit(s)) => {
                self.parse_string_or_interpolated(s)?
            }
            Some(Token::MultiLineStringLit(s)) => self.parse_multiline_string(s)?,
            Some(Token::RawStringLit(s)) => {
                // w214a：`r"x"` 是 Rune 字面量（同 parse_primary 处的说明）。
                let mut it = s.chars();
                match (it.next(), it.next()) {
                    (Some(c), None) => Expr::Rune(c),
                    _ => Expr::String(s),
                }
            }
            Some(Token::HashRawStringLit(s)) | Some(Token::SingleQuoteStringLit(s)) => Expr::String(s),
            Some(Token::Ident(name)) => {
                // 泛型实参形式的主体：match (A<Bool>)
                if self.check(&Token::Lt) {
                    let _ = self.parse_opt_type_args()?;
                }
                if self.check(&Token::LParen) {
                    // 函数调用
                    self.advance();
                    let (args, named_args) = self.parse_args()?;
                    self.expect(Token::RParen)?;
                    Expr::Call {
                        name,
                        type_args: None,
                        args,
                        named_args,
                    }
                } else {
                    Expr::Var(name)
                }
            }
            Some(Token::LParen) => {
                // `()` 空元组（如 while (let _ <- ())、match (())）
                if self.check(&Token::RParen) {
                    self.advance();
                    Expr::Tuple(vec![])
                } else {
                    let first = self.parse_expr()?;
                    let expr = if self.check(&Token::Comma) {
                        let mut elts = vec![first];
                        while self.check(&Token::Comma) {
                            self.advance();
                            elts.push(self.parse_expr()?);
                        }
                        Expr::Tuple(elts)
                    } else {
                        first
                    };
                    self.expect(Token::RParen)?;
                    mark_paren_lambda(expr)
                }
            }
            Some(Token::LBrace) if self.check(&Token::RBrace) => {
                // match {} — 空块不能作为 match 主体
                return self.bail(ParseError::UnexpectedToken(
                    Token::LBrace,
                    "match 表达式".to_string(),
                ));
            }
            Some(_) => {
                // 其他表达式起点（Some/None/lambda 字面量等）：回退后走通用一元表达式解析
                self.pos = self.pos.saturating_sub(1);
                return self.parse_unary();
            }
            None => return self.bail(ParseError::UnexpectedEof),
        };

        // 处理后缀表达式 (字段访问、方法调用、数组索引、类型转换)
        loop {
            match self.peek() {
                Some(Token::Dot) => {
                    self.advance();
                    let field = match self.advance() {
                        Some(Token::Ident(name)) => name,
                        Some(Token::None) => "None".to_string(),
                        Some(Token::Some) => "Some".to_string(),
                        Some(Token::Ok) => "Ok".to_string(),
                        Some(Token::Err) => "Err".to_string(),
                        Some(tok) => {
                            return self
                                .bail(ParseError::UnexpectedToken(tok, "字段名".to_string()))
                        }
                        None => return self.bail(ParseError::UnexpectedEof),
                    };
                    if self.check(&Token::LParen) {
                        // 方法调用 obj.method(args)，如 Registration.find(name)
                        self.advance();
                        let (args, named_args) = self.parse_args()?;
                        self.expect(Token::RParen)?;
                        expr = Expr::MethodCall {
                            object: Box::new(expr),
                            method: field,
                            args,
                            named_args,
                            type_args: None,
                            optional: false,
                        };
                    } else {
                        expr = Expr::Field {
                            object: Box::new(expr),
                            field,
                        };
                    }
                }
                Some(Token::LBracket) => {
                    self.advance();
                    let index = self.parse_expr()?;
                    self.expect(Token::RBracket)?;
                    expr = Expr::Index {
                        array: Box::new(expr),
                        index: Box::new(index),
                    };
                }
                Some(Token::As) => {
                    self.advance();
                    let target_ty = self.parse_type()?;
                    expr = Expr::Cast {
                        expr: Box::new(expr),
                        target_ty,
                    };
                }
                // 可选链 obj?.field / obj?.method()
                Some(Token::Question) if matches!(self.peek_next(), Some(Token::Dot)) => {
                    self.advance(); // consume ?
                    self.advance(); // consume .
                    let field = match self.advance_ident() {
                        Some(n) => n,
                        None => {
                            let tok = self.advance().unwrap_or(Token::Semicolon);
                            return self
                                .bail(ParseError::UnexpectedToken(tok, "字段名".to_string()));
                        }
                    };
                    if self.check(&Token::LParen) {
                        self.advance();
                        let (args, named_args) = self.parse_args()?;
                        self.expect(Token::RParen)?;
                        expr = Expr::MethodCall {
                            object: Box::new(expr),
                            method: field,
                            args,
                            named_args,
                            type_args: None,
                            optional: true,
                        };
                    } else {
                        expr = Expr::OptionalChain {
                            object: Box::new(expr),
                            field,
                            type_args: None,
                        };
                    }
                }
                _ => break,
            }
        }

        Ok(expr)
    }

    /// 解析 for 循环的可迭代表达式（支持范围 expr..expr : step）
    pub(crate) fn parse_for_iterable(&mut self) -> Result<Expr, ParseErrorAt> {
        let start = self.parse_expr()?;
        if self.check(&Token::DotDot) || self.check(&Token::DotDotEq) {
            let inclusive = self.check(&Token::DotDotEq);
            self.advance();
            let end_start = self.pos;
            let end = self.parse_expr()?;
            let end_end = self.pos;
            let step = if self.check(&Token::Colon) {
                if Self::range_step_end_rejects(&end)
                    && !self.span_is_whole_group(end_start, end_end)
                {
                    return self.bail(ParseError::Message(
                        "范围步长 `:` 不能紧跟位逻辑/关系/逻辑运算构成的端点表达式（4.19(3)）"
                            .to_string(),
                    ));
                }
                self.advance();
                Some(Box::new(self.parse_expr()?))
            } else {
                None
            };
            Ok(Expr::Range {
                start: Box::new(start),
                end: Box::new(end),
                inclusive,
                step,
            })
        } else {
            Ok(start)
        }
    }

    /// 解析 match 分支列表
    ///
    /// `selector` 为 match 选择子表达式，用于 4.4.1.4(5)：元组模式中的常量
    /// 字面量须与选择子元组对应元素类型一致。
    pub(crate) fn parse_match_arms(
        &mut self,
        selector: &Expr,
    ) -> Result<Vec<MatchArm>, ParseErrorAt> {
        let mut arms = Vec::new();

        while !self.check(&Token::RBrace) && self.peek().is_some() {
            // cjc: match 分支使用 case 关键字
            if matches!(self.peek(), Some(Token::Case)) {
                self.advance();
            }
            self.pattern_int_suffixes.clear();
            // w239a：无选择器 match 允许 `case <布尔表达式> =>`（官方 core/box.cj
            // `case this.value < other.value`、math/math_funcs.cj `case Int64(x) % 2 == 0`、
            // unittest/report_unittest_xml.cj `case !s.isEmpty()`）。模式解析失败、
            // 或模式后仍跟着二元运算符时，回退/重解析为表达式并落为 Guard。
            let pat_start = self.pos;
            self.pushback = None;
            let mut pattern = match self.parse_pattern() {
                Ok(p) => p,
                Err(pat_err) => {
                    // 仅在“此处不是模式形态”时回退为表达式（如 `case this < other`、
                    // `case !flag`、`case Int64(x) % 2 == 0`）。定义性模式错误
                    // （如嵌套 `|` 的 `'|' is not allowed here`）必须原样返回。
                    let shape_err = match &pat_err.error {
                        ParseError::UnexpectedToken(_, m) => m.contains("模式"),
                        ParseError::UnexpectedEof => true,
                        _ => false,
                    };
                    if !shape_err {
                        return Err(pat_err);
                    }
                    self.pos = pat_start;
                    self.pushback = None;
                    match self.parse_expr() {
                        Ok(expr) => Pattern::Guard(Box::new(expr)),
                        Err(_) => return Err(pat_err),
                    }
                }
            };
            if matches!(
                self.peek(),
                Some(
                    Token::AndAnd
                        | Token::OrOr
                        | Token::Eq
                        | Token::NotEq
                        | Token::Lt
                        | Token::Gt
                        | Token::LtEq
                        | Token::GtEq
                        | Token::Plus
                        | Token::Minus
                        | Token::Star
                        | Token::Slash
                        | Token::Percent
                        | Token::QuestionQuestion
                        | Token::Pipeline
                )
            ) {
                self.pos = pat_start;
                self.pushback = None;
                let expr = self.parse_expr()?;
                pattern = Pattern::Guard(Box::new(expr));
            }
            // b139b：cjc 1.0.5 无范围模式语法（`case 1..3` 报
            // `expected '=>' in case, found '..'`）。
            if Self::pattern_contains_range(&pattern) {
                return self.bail_at(
                    ParseError::Message("expected '=>' in case, found '..'".to_string()),
                    self.at_prev(),
                );
            }
            self.check_tuple_pattern_literal_types(selector, &pattern)?;

            // 可选的守卫条件 (cjc 用 where / == expr，cjwasm 兼容 if)
            let guard = if self.check(&Token::If) {
                self.advance();
                Some(Box::new(self.parse_expr()?))
            } else if matches!(self.peek(), Some(Token::Where)) {
                self.advance();
                Some(Box::new(self.parse_expr()?))
            } else if self.check(&Token::Eq) {
                // cjc: case pattern == expr => body 表示 subject == expr
                self.advance();
                let right = self.parse_expr()?;
                Some(Box::new(Expr::Binary {
                    op: BinOp::Eq,
                    left: Box::new(Expr::Var("__match_val".to_string())),
                    right: Box::new(right),
                }))
            } else {
                None
            };

            // cjc 兼容: case pattern => body 或 case pattern = body；跳过中间的 ++/-- 或多余的 break/continue
            while self.check(&Token::Incr)
                || self.check(&Token::Decr)
                || self.check(&Token::Break)
                || self.check(&Token::Continue)
            {
                self.advance();
            }
            if !self.check(&Token::FatArrow) && !self.check(&Token::Assign) {
                return self.bail(ParseError::UnexpectedToken(
                    self.peek().cloned().unwrap_or(Token::FatArrow),
                    "`=>` 或 `=`".to_string(),
                ));
            }
            self.advance();
            // cjc: case X => 后可为多句语句，直到下一个 case 或 }
            let body_stmts = self.parse_stmts_until_case_or_rbrace()?;
            let body = Box::new(if body_stmts.is_empty() {
                Expr::Block(vec![], None)
            } else if body_stmts.len() == 1
                && matches!(body_stmts.first(), Some(Stmt::Expr(Expr::Block(_, _))))
            {
                // `case X => { ... }`：语句解析会把整个 `{...}` 当成一个块表达式语句，
                // 若原样提升为 result 会形成「外层空块 + result=内层块」的双层结构，
                // 内层块在 CHIR lowering 中可能落入默认 Nop 分支，导致分支体内的赋值/
                // return 被静默丢弃（例如在 match 分支内重绑定循环变量会导致死循环）。
                // 这里直接把单层花括号块展开为分支体，与多语句分支保持同构。
                if let Some(Stmt::Expr(Expr::Block(inner_stmts, inner_result))) =
                    body_stmts.into_iter().next()
                {
                    Expr::Block(inner_stmts, inner_result)
                } else {
                    unreachable!()
                }
            } else {
                // 与块表达式解析保持一致：最后一条 Stmt::Expr 提升为 block result，
                // 使得 match arm body 能在表达式上下文中正确产生值。
                let mut stmts = body_stmts;
                let result = if let Some(Stmt::Expr(_)) = stmts.last() {
                    if let Some(Stmt::Expr(e)) = stmts.pop() {
                        Some(Box::new(e))
                    } else {
                        None
                    }
                } else {
                    None
                };
                Expr::Block(stmts, result)
            });

            arms.push(MatchArm {
                pattern,
                guard,
                body,
            });

            // 可选的逗号分隔
            if self.check(&Token::Comma) {
                self.advance();
            }
        }

        Ok(arms)
    }

    /// 4.4.1.4(5)：元组模式中的常量字面量必须与选择子元组对应元素类型一致。
    ///
    /// 解析器已把选择子/模式的元组字面量结构保留下来，且 `pattern_int_suffixes`
    /// 记录了顶层元组模式各元素的整数字面量后缀。仅在：
    /// - 选择子为元组字面量 `Expr::Tuple`；
    /// - 模式为同元数元组 `Pattern::Tuple`，且各元素均为整数字面量；
    /// - 对应选择子元素带显式整型后缀、模式元素带显式后缀
    /// 时逐元素比对；其余形态（变量选择子、无后缀字面量、嵌套元组等）保守跳过。
    fn check_tuple_pattern_literal_types(
        &mut self,
        selector: &Expr,
        pattern: &Pattern,
    ) -> Result<(), ParseErrorAt> {
        let (sel_elems, pat_elems) = match (selector, pattern) {
            (Expr::Tuple(s), Pattern::Tuple(p)) => (s, p),
            _ => return Ok(()),
        };
        if sel_elems.len() != pat_elems.len()
            || self.pattern_int_suffixes.len() != pat_elems.len()
        {
            return Ok(());
        }
        for (i, pe) in pat_elems.iter().enumerate() {
            if !matches!(pe, Pattern::Literal(Literal::Integer(_))) {
                return Ok(());
            }
            let pat_suf = match self.pattern_int_suffixes.get(i).copied().flatten() {
                Some(s) => s,
                None => continue,
            };
            let sel_suf = match &sel_elems[i] {
                Expr::IntegerSuffixed(_, s) => *s,
                _ => continue,
            };
            if sel_suf != pat_suf {
                let (start, end) = self.at_prev();
                return Err(ParseErrorAt {
                    error: ParseError::Message(format!(
                        "元组模式第 {} 个常量字面量类型与选择子元素类型不一致（4.4.1.4(5)）：模式 {:?}，选择子 {:?}",
                        i + 1,
                        pat_suf,
                        sel_suf
                    )),
                    byte_start: start,
                    byte_end: end,
                });
            }
        }
        Ok(())
    }

    /// 解析字符串（普通或插值）
    pub(crate) fn parse_string_or_interpolated(
        &mut self,
        s: StringOrInterpolated,
    ) -> Result<Expr, ParseErrorAt> {
        match s {
            StringOrInterpolated::Plain(text) => Ok(Expr::String(text)),
            StringOrInterpolated::Interpolated(parts) => {
                let mut result_parts = Vec::new();
                for part in parts {
                    match part {
                        StringPart::Literal(text) => {
                            if !text.is_empty() {
                                result_parts.push(InterpolatePart::Literal(text));
                            }
                        }
                        StringPart::Interpolation(expr_text) => {
                            // 解析表达式文本
                            let expr = self.parse_interpolation_expr(&expr_text)?;
                            result_parts.push(InterpolatePart::Expr(Box::new(expr)));
                        }
                    }
                }
                Ok(Expr::Interpolate(result_parts))
            }
        }
    }

    /// 解析多行字符串（可能含 ${...} 插值）。
    ///
    /// 插值内容必须是可解析的表达式（或语句序列）；无法解析时报错，不回退。
    pub(crate) fn parse_multiline_string(
        &mut self,
        s: StringOrInterpolated,
    ) -> Result<Expr, ParseErrorAt> {
        let parts = match s {
            StringOrInterpolated::Plain(text) => return Ok(Expr::String(text)),
            StringOrInterpolated::Interpolated(parts) => parts,
        };
        // 插值内容必须是可解析的表达式（或语句序列）。含插值却无法解析时
        // 按解析错误处理（1.3.6(9)）：不得静默回退为普通字符串字面量，否则
        // 形如 `$`{1 2}` 的非法插值会被错误接受。
        self.parse_string_or_interpolated(StringOrInterpolated::Interpolated(parts))
    }

    /// 解析插值表达式内的文本。
    ///
    /// 规范允许 `${...}` 内前导分号（如 `${;;;1 + 2}`），但插值内容必须是表达式；
    /// 含声明的插值需要类型检查，这里不展开，交由表达式解析器判定。
    pub(crate) fn parse_interpolation_expr(&self, expr_text: &str) -> Result<Expr, ParseErrorAt> {
        use crate::lexer::Lexer;

        let lexer = Lexer::new(expr_text);
        let tokens: Result<Vec<_>, _> = lexer.collect();
        let tokens = tokens.map_err(|e| ParseErrorAt {
            error: ParseError::UnknownType(format!("插值表达式词法错误: {}", e)),
            byte_start: self.at_prev().0,
            byte_end: self.at_prev().1,
        })?;

        let mut parser = Parser::new(tokens).with_source(expr_text);
        // 插值表达式在原上下文中求值：继承 `this` 可用性与当前泛型参数，
        // 避免方法体 `"${this.x}"` 被误判为“this 仅可在方法体内使用”。
        parser.receiver_name = self.receiver_name.clone();
        parser.current_type_params = self.current_type_params.clone();
        // 跳过前导分号（`${;;;expr}`）
        while parser.check(&Token::Semicolon) {
            parser.advance();
        }
        if parser.peek().is_none() {
            return Err(ParseErrorAt {
                error: ParseError::UnexpectedEof,
                byte_start: self.at_prev().0,
                byte_end: self.at_prev().1,
            });
        }
        // `${ var a = 1; var b = 2; a + b }`：插值内允许语句序列，块的值取最后一条表达式
        let mut stmts = parser.parse_stmts()?;
        if stmts.len() == 1 {
            if let Some(Stmt::Expr(e)) = stmts.pop() {
                return Ok(e);
            }
        }
        let result = if matches!(stmts.last(), Some(Stmt::Expr(_))) {
            match stmts.pop() {
                Some(Stmt::Expr(e)) => Some(Box::new(e)),
                _ => None,
            }
        } else {
            None
        };
        Ok(Expr::Block(stmts, result))
    }

    /// 当前 token 为 `{` 时，判断花括号内容是否像结构体字段初始化列表。
    ///
    /// 用于区分 `S { x: 1 }`（结构体字面量）与 `Column { stmt; stmt }`（尾随闭包调用）。
    /// 字段形态：`name:`、`name =`、简写 `name,` / `name }`；空 `{}` 视为字段列表。
    fn looks_like_struct_init_body(&self) -> bool {
        match self.peek_next() {
            Some(Token::RBrace) => true,
            Some(Token::Ident(_)) => matches!(
                self.peek_at(2),
                Some(Token::Colon) | Some(Token::Assign) | Some(Token::Comma) | Some(Token::RBrace)
            ),
            _ => false,
        }
    }

    /// 检查 < 后面是否看起来像泛型方法调用
    /// 当前 token 为 `{` 时，判断该花括号是否开始一个闭包（lambda），
    /// 形如 `{ => ... }`、`{ x => ... }`、`{ _ => ... }`、`{ x: T => ... }`、
    /// `{ a, b => ... }`。用于区分结构体初始化与尾随闭包。
    pub(crate) fn brace_starts_lambda(&self) -> bool {
        match self.peek_next() {
            Some(Token::FatArrow) => true,
            Some(Token::Ident(_)) | Some(Token::Underscore) => {
                // `{ x => ... }`：参数名后直接 =>
                if matches!(self.peek_at(2), Some(Token::FatArrow)) {
                    return true;
                }
                // `{ x: T => ... }` / `{ a, b => ... }` 与结构体初始化 `{ x: value }`
                // 形似，需向前扫描顶层是否存在 `=>` 才能区分。
                if matches!(
                    self.peek_at(2),
                    Some(Token::Colon) | Some(Token::Comma)
                ) {
                    let mut depth = 0i32;
                    let mut i = self.pos;
                    while i < self.tokens.len() {
                        match &self.tokens[i].1 {
                            Token::LBrace => depth += 1,
                            Token::RBrace => {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            Token::FatArrow if depth == 1 => return true,
                            _ => {}
                        }
                        i += 1;
                    }
                }
                false
            }
            _ => false,
        }
    }

    /// 用于区分 obj.method<T>() 和 obj.field < value
    fn looks_like_generic_method_call(&self) -> bool {
        // 启发式：区分 obj.method<Type>(args) 与比较运算符 obj.field < value
        let next = match self.peek_at(1) {
            Some(n) => n,
            None => return false,
        };
        // `x < Float64.NaN` 这类比较：`<` 后的基础类型紧跟 '.'（静态成员访问）时
        // 是右值，不是类型实参。
        if matches!(
            next,
            Token::TypeInt8
                | Token::TypeInt16
                | Token::TypeInt32
                | Token::TypeInt64
                | Token::TypeIntNative
                | Token::TypeUInt8
                | Token::TypeUInt16
                | Token::TypeUInt32
                | Token::TypeUInt64
                | Token::TypeUIntNative
                | Token::TypeFloat16
                | Token::TypeFloat32
                | Token::TypeFloat64
                | Token::TypeRune
                | Token::TypeBool
                | Token::TypeString
        ) && matches!(self.peek_at(2), Some(Token::Dot))
        {
            return false;
        }
        // 内置类型关键字（非 Ident）在表达式中不能作为比较右值，肯定是类型实参。
        // w239a：但 `obj.field < Int64(x)` 里的 `Int64(x)` 是类型转换调用而非
        // 类型实参列表——`<` 后紧跟的 `(` 说明这是比较右侧的调用表达式
        // （官方 time/zone_info_read.cj: `buffer.position < Int64(dataOffset)`）。
        if matches!(
            next,
            Token::TypeInt8
                | Token::TypeInt16
                | Token::TypeInt32
                | Token::TypeInt64
                | Token::TypeIntNative
                | Token::TypeUInt8
                | Token::TypeUInt16
                | Token::TypeUInt32
                | Token::TypeUInt64
                | Token::TypeUIntNative
                | Token::TypeFloat16
                | Token::TypeFloat32
                | Token::TypeFloat64
                | Token::TypeRune
                | Token::TypeBool
                | Token::TypeNothing
                | Token::TypeUnit
                | Token::TypeString
                | Token::TypeArray
                | Token::TypeTuple
                | Token::TypeRange
                | Token::TypeOption
                | Token::TypeResult
                | Token::TypeSlice
                | Token::TypeMap
                | Token::TypeVArray
                | Token::LParen
                | Token::LBracket
        ) {
            // w239a：`obj.field < Int64(x)` — 关键字类型后紧跟 `(` 是类型转换调用，
            // `<` 为比较运算符而非泛型方法调用。（`obj.m<(A,B)>(x)` 的 next 本身
            // 是 `(`，其 peek_at(2) 不作为判据。）
            if !matches!(next, Token::LParen | Token::LBracket)
                && matches!(self.peek_at(2), Some(Token::LParen))
            {
                return false;
            }
            return true;
        }
        // 对于标识符，只有当 <Ident> 后面紧跟 > 或 , 时才认为是泛型类型实参
        // 否则（如 < range.start）视为比较运算符
        if matches!(next, Token::Ident(_)) {
            if matches!(self.peek_at(2), Some(Token::Gt | Token::Comma)) {
                return true;
            }
            // w114a：标识符类型实参本身带嵌套泛型实参（`m<Gen<Int64>>(...)`）时，
            // `<` 后的第二个 token 是 `<`。此前直接判为非泛型调用，整段被当作
            // `<`/`>` 比较链解析（调用结果静态类型退化为 Bool，`make<Box<Int64>>`
            // 的链式调用因此读到零值）。这里落到下方配对扫描确认完整闭合。
            if !matches!(self.peek_at(2), Some(Token::Lt)) {
                return false;
            }
        }
        // 显式类型实参的合法性由语义检查保证：这里还需把 `m<1>(...)`、`m<_>(...)`、
        // `m<1 + 2>(...)` 这类“<...> 后紧接调用括号”的形态识别为泛型调用，
        // 交由 parse_type 在遇到非法类型实参时报错（6.1.2.4(24)）。
        //
        // 形如 `a < b > (c)` 的链式比较在仓颉中恒为类型错误（Bool 无法与其它类型比较），
        // 因此只要匹配到配对的 `>` 且其后紧跟 `(` / `{`，即可安全判定为泛型调用。
        //
        // w114a：depth 以 1 起（当前 `<` 即外层类型实参列表），`>>` 一次关闭两层。
        // 嵌套泛型实参（`m<Gen<Int64>>(...)`）的 `>>` 必须同时消费内层与外层。
        let mut depth: usize = 1;
        let mut nest: usize = 0;
        let mut i = 1usize;
        loop {
            match self.peek_at(i) {
                None => return false,
                Some(Token::LParen) | Some(Token::LBracket) | Some(Token::LBrace) => nest += 1,
                Some(Token::RParen) | Some(Token::RBracket) | Some(Token::RBrace) => {
                    if nest == 0 {
                        return false;
                    }
                    nest -= 1;
                }
                Some(Token::Semicolon) if nest == 0 => return false,
                Some(Token::Lt) if nest == 0 => depth += 1,
                Some(Token::Gt) if nest == 0 => {
                    if depth == 1 {
                        return matches!(
                            self.peek_at(i + 1),
                            Some(Token::LParen) | Some(Token::LBrace)
                        );
                    }
                    depth -= 1;
                }
                Some(Token::Shr) if nest == 0 => {
                    // `>>` 关闭两层泛型（内层 + 外层在此一并闭合时，下一个 token
                    // 就是调用括号/尾随闭包）。
                    if depth == 2 {
                        return matches!(
                            self.peek_at(i + 1),
                            Some(Token::LParen) | Some(Token::LBrace)
                        );
                    }
                    if depth < 2 {
                        return false;
                    }
                    depth -= 2;
                }
                _ => {}
            }
            i += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Lexer;

    fn parse_ok(src: &str) {
        let tokens: Result<Vec<_>, _> = Lexer::new(src).collect();
        let tokens = tokens.expect("lex error");
        let mut parser = Parser::new(tokens).with_source(src);
        parser
            .parse_program()
            .unwrap_or_else(|e| panic!("期望解析成功，实际报错: {:?}", e));
    }

    #[test]
    fn test_lift_trailing_literal_range_in_slice_start() {
        // `a[a.size-2..a.size]`：整数字面量范围 `2..a.size` 作为 `-` 右操作数
        // 被提前结合，提升后应还原为 `(a.size-2)..a.size`。
        let field = |name: &str| Expr::Field {
            object: Box::new(Expr::Var("a".to_string())),
            field: name.to_string(),
        };
        let e = Expr::Binary {
            op: BinOp::Sub,
            left: Box::new(field("size")),
            right: Box::new(Expr::Range {
                start: Box::new(Expr::Integer(2)),
                end: Box::new(field("size")),
                inclusive: false,
                step: None,
            }),
        };
        match Parser::lift_trailing_literal_range(e) {
            Expr::Range { start, end, .. } => {
                assert!(
                    matches!(*start, Expr::Binary { op: BinOp::Sub, .. }),
                    "起点应为 (a.size-2) 二元表达式"
                );
                assert!(matches!(*end, Expr::Field { .. }), "上界应保持 a.size");
            }
            other => panic!("应提升为 Range，实际 {:?}", other),
        }
    }

    /// w125a：表达式上下文的 `return` 后跟换行赋值语句时按无值返回处理
    /// （b125a 实测 cjc nl09：`x != 2 || return` + 换行 `g = g + 10` → g=12）；
    /// 同一行 `return 5` 仍为带值返回（nl07）。
    #[test]
    fn test_w125a_return_expr_then_assignment_line() {
        let src = "x != 2 || return\ng = 1";
        let tokens: Result<Vec<_>, _> = Lexer::new(src).collect();
        let tokens = tokens.expect("lex error");
        let mut parser = Parser::new(tokens).with_source(src);
        let e = parser.parse_expr().expect("应解析成功");
        match e {
            Expr::Binary { op: BinOp::LogicalOr, right, .. } => {
                assert!(
                    matches!(*right, Expr::Return(None)),
                    "换行赋值前应为无值 return，实际 {:?}",
                    right
                );
            }
            other => panic!("期望 || 表达式，实际 {:?}", other),
        }

        let src2 = "x || return 5";
        let tokens: Result<Vec<_>, _> = Lexer::new(src2).collect();
        let tokens = tokens.expect("lex error");
        let mut parser = Parser::new(tokens).with_source(src2);
        let e = parser.parse_expr().expect("应解析成功");
        match e {
            Expr::Binary { op: BinOp::LogicalOr, right, .. } => {
                assert!(
                    matches!(*right, Expr::Return(Some(_))),
                    "同一行 return 5 应为带值返回，实际 {:?}",
                    right
                );
            }
            other => panic!("期望 || 表达式，实际 {:?}", other),
        }
    }

    #[test]
    fn test_match_paren_binary_subject() {
        // match (i % 4) — 括号内主体支持完整二元表达式
        parse_ok("func f(i: Int64) { let x = match (i % 4) { case _ => 0 } }");
        parse_ok("func f(i: Int64) { let x = match (i + 1) { case _ => 0 } }");
    }

    #[test]
    fn test_trailing_lambda_expression_body() {
        // f{-1} / obj.m{expr} — 表达式体尾随 lambda
        parse_ok("func f() { let x = foo{-1} }");
        parse_ok("func f() { let x = obj.getOrDefault{-1} }");
        parse_ok("func f() { let x = foo { stmt } }");
    }

    #[test]
    fn test_call_trailing_comma() {
        parse_ok("func f() { g(1, 2,) }");
        parse_ok("func f() { g() }");
    }

    #[test]
    fn test_multi_arg_index() {
        // 自定义 operator[] 的多参数下标
        parse_ok("func f(op: Int64) { let x = op[1, 2, false] }");
    }

    #[test]
    fn test_destructor_with_parens() {
        parse_ok("class A { ~init() {} }");
        // 6.1.2.5(3)：finalizer 参数括号 `()` 必需，`~init {}` 为语法错误。
        let src = "class A { ~init {} }";
        let tokens: Result<Vec<_>, _> = Lexer::new(src).collect();
        let tokens = tokens.expect("lex error");
        let mut parser = Parser::new(tokens).with_source(src);
        assert!(
            parser.parse_program().is_err(),
            "finalizer 缺参数括号应报语法错误:\n{}",
            src
        );
    }

    #[test]
    fn test_bodyless_prop_in_class() {
        // 抽象/无体属性声明（无 get/set 块）
        parse_ok("abstract class A { public mut prop x: Int64\n public prop y: Int64 }");
    }

    #[test]
    fn test_import_internal_segment() {
        parse_ok("import std.unittest.mock.internal.*");
        parse_ok("import std.unittest.mock.internal.{createMock, createSpy}");
    }

    #[test]
    fn test_protected_class_at_top_level() {
        // `protected` 在顶层也可以是类的可见性修饰符，而非 protected package
        parse_ok("protected class A {}");
    }

    #[test]
    fn test_for_in_block_not_swallowed_as_lambda() {
        // for x in arr { ... } 的 { 是循环体，不能被解析为尾随 lambda
        parse_ok("func f() { for x in arr { x } }");
    }

    #[test]
    fn test_return_as_paren_expression() {
        // `(x ?? return)` — return 作为表达式，右括号终止其可选的返回值
        parse_ok("func f(): Int64 { let m = (x ?? return)\n 0 }");
    }
}

mod expr_tests {
    use crate::pipeline::parse_source;

    fn ok(src: &str) {
        if let Err(e) = parse_source(src) {
            panic!("parse failed: {}\nsource:\n{}", e, src);
        }
    }

    #[test]
    fn test_match_parenthesized_expression_subject() {
        ok(r#"
main() {
    var i = 0
    match (i + 10) {
        case 10 => 1
        case _ => 0
    }
}
"#);
    }

    #[test]
    fn test_consecutive_array_literal_statements() {
        ok(r#"
func foo() { 321 }
main() {
    [1, 2, 3]
    ['a', 'b', 'c']
    [0x23.2p1, 1.2, 3.21e5]
    [1..3, 2..4, 3..=6]
    [[1, 2], [3, 4]]
    [foo, { => 42 }]
    return 0
}
"#);
    }

    #[test]
    fn test_optional_chain_forms() {
        ok(r#"
class S {
    var id = 1
    func f() {}
    func vf() {}
}
main() {
    let s: ?S = S()
    s?.f?{}
    s?.vf{}
    s?.id<Int64>
    s?.a
}
"#);
    }

    #[test]
    fn test_multi_index_expression() {
        ok(r#"
class C {
    operator func [](i: Int64, j: Int64): Int64 { i + j }
}
main() {
    let c = C()
    let v = c[0, 1]
}
"#);
    }

    #[test]
    fn test_interpolation_with_statements() {
        ok(r#"
main() {
    let a = "Bla ${ var x = 1; var y = 2; x + y } bla"
    let b = "${ 1 + 1 }"
    return 0
}
"#);
    }

    #[test]
    fn test_hex_literal_range() {
        ok(r#"
main() {
    let a = 0x1..5
    let b = -0x83c91..=0o3470601:5
}
"#);
    }

    #[test]
    fn test_range_with_step_precedence() {
        ok(r#"
main() {
    let a = 0 * 1 .. 3 + 3:1 + 1
}
"#);
    }

    #[test]
    fn test_super_index_assignment() {
        ok(r#"
open class A {}
class B <: A {
    func g() {
        super[0] = 1
    }
}
main() {}
"#);
    }

    #[test]
    fn test_generic_static_call_type_args_parsed() {
        // 合法显式类型实参仍应正常解析为泛型调用。
        ok(r#"
class Test { static func f<T1, T2>(x: Int64) {} }
main() { Test.f<Int64, String>(1) }
"#);
        ok(r#"
class Test { static func f<T1>(x: Int64) {} }
main() { Test.f<Array<Int64>>(1) }
"#);
    }

    #[test]
    fn test_generic_static_call_invalid_type_args_rejected() {
        // 6.1.2.4(24)：`<...>` 后紧跟调用括号时按泛型实参解析，非类型实参报语法错误。
        fn err(src: &str) {
            assert!(parse_source(src).is_err(), "expected parse error:\n{}", src);
        }
        err("class Test { static func f<T>() {} }\nmain() { Test.f<1>() }");
        err("class Test { static func f<T>() {} }\nmain() { Test.f<_>() }");
        err("class Test { static func f<T>() {} }\nmain() { Test.f<1 + 2>() }");
        err("class Test { static func f<T>() {} }\nmain() { Test.f<if (true) {1} else {2}>() }");
    }

    /// 仅解析（不跑语义校验），断言解析失败。
    fn parse_err_only(src: &str) {
        let tokens: Result<Vec<_>, _> = crate::lexer::Lexer::new(src).collect();
        let tokens = tokens.expect("lex error");
        let mut parser = crate::parser::Parser::new(tokens).with_source(src);
        assert!(
            parser.parse_program().is_err(),
            "期望解析失败，实际成功:\n{}",
            src
        );
    }

    /// 仅解析（不跑语义校验），断言解析成功。
    fn parse_ok_only(src: &str) {
        let tokens: Result<Vec<_>, _> = crate::lexer::Lexer::new(src).collect();
        let tokens = tokens.expect("lex error");
        let mut parser = crate::parser::Parser::new(tokens).with_source(src);
        parser
            .parse_program()
            .unwrap_or_else(|e| panic!("期望解析成功，实际报错: {:?}\n{}", e, src));
    }

    #[test]
    fn test_w12d_try_requires_catch_or_finally() {
        // 12.1.1(2)：普通 try 表达式（无资源声明）必须至少有一个 catch 或 finally 块。
        parse_err_only("main() { try {} }");
        // 合法的 try 形态仍应解析成功。
        parse_ok_only("main() { try {} catch (_) {} }");
        parse_ok_only("main() { try {} catch (e: Exception) {} }");
        parse_ok_only("main() { try {} finally {} }");
        // try-with-resources 允许既无 catch 也无 finally。
        parse_ok_only("main() { try (r = 1) {} }");
    }

    #[test]
    fn test_w28a_parser_negative_clusters() {
        // 4.22：`??` 缺少右操作数（换行后为 return）。
        parse_err_only("main() { Option<Int64>.None ??\n return }");
        parse_err_only("main() { let x = Option<Int64>.None\n x??\n return }");
        // 同行的 `o ?? return 0` 仍合法（return 作 Nothing 类型操作数）。
        parse_ok_only("main() { let o: Option<Int64> = None\n let x = o ?? return 0 }");
        // 4.19：`[..=]` 缺少上界表达式；`[..]` 仍合法。
        parse_err_only("main() { let a = [1, 2, 3]\n a[..=]\n return }");
        parse_ok_only("main() { let a = [1, 2, 3]\n a[..]\n return }");
    }

    #[test]
    fn test_w15c_range_non_associative() {
        // 4.28(32)/(33)：范围运算符不满足结合性。结束值的嵌套在语义阶段判定
        // （1.4(23)），解析器只负责“步长中再次出现范围”的形态。
        parse_err_only("main() { var arr = [1,2,3]\n arr[0..=2:1..=3:1]\n return }");
        // 单个范围（含步长）仍合法。
        parse_ok_only("main() { var arr = [1,2,3]\n arr[0..2]\n return }");
        parse_ok_only("main() { var arr = [1,2,3]\n arr[0..=2:1]\n return }");
        parse_ok_only("main() { var arr = [1,2,3]\n arr[..2]\n return }");
    }

    #[test]
    fn test_w15c_incr_decr_non_associative() {
        // 4.28(8)/(9)、4.14(4)：`++`/`--` 不满足结合性。
        parse_err_only("main() { var p = 0\n p ++ ++\n return }");
        parse_err_only("main() { var p = 0\n p -- --\n return }");
        parse_ok_only("main() { var p = 0\n p++\n return }");
    }

    #[test]
    fn test_w15c_as_is_non_associative_but_parens_ok() {
        // 4.17(2)/(25)/(26)：`as`/`is` 不满足结合性；括号可改变结合。
        parse_err_only("main() { let x = 1 as Int64 as Int32 }");
        parse_err_only("main() { let x = 1 as Int64 is Int32 }");
        parse_err_only("main() { let x = 1 is Int64 is Int32 }");
        parse_ok_only("main() { let x = (1 as Int64) as Int32 }");
        parse_ok_only("main() { let x = (1 is Int64) is Bool }");
        parse_ok_only("main() { let x = (1 as Int64) is Int32 }");
    }

    #[test]
    fn test_w18d_named_arg_ordering_and_duplicate() {
        // 3.2.3.1：命名实参之后不能出现位置实参。
        parse_err_only("func f(a: Int32, b!: Int32) { }\nmain() { f(b: 6, 12) }");
        parse_err_only(
            "func f(a: Int32, b: Int32, c!: Int32) { }\nmain() { f(6, c: 6, 12) }",
        );
        // 位置实参在前、命名实参在后合法。
        parse_ok_only("func f(a: Int32, b!: Int32) { }\nmain() { f(6, b: 12) }");
        // 命名实参重复非法。
        parse_err_only("func f(a!: Int32) { }\nmain() { f(a: 1, a: 2) }");
    }

    #[test]
    fn test_w19a_incr_decr_only_on_postfix_lvalue() {
        // 4.14(3)/(4)：++/-- 只能作用于后缀表达式形式的左值。
        parse_err_only("main() { var p = 3\nvar q = 4\n(p + q)++ }");
        parse_err_only("main() { var p = 3\nvar q = 4\n(p + q)-- }");
        parse_err_only("main() { var i: Int32 = 5\ni--++ }");
        // 正例：变量与下标/字段左值。
        parse_ok_only("main() { var x: Int64 = 1\nx++ }");
        parse_ok_only("main() { var a = [1, 2]\na[0]++ }");
    }

    #[test]
    fn test_w19a_lambda_immediate_call_not_inlined_with_break() {
        use crate::ast::{Expr, Stmt};
        use crate::lexer::Lexer;
        use crate::parser::Parser;
        /// 解析后是否仍保留 `λ(...)` 形式的调用（即未被内联）。
        fn has_lambda_invocation(src: &str) -> bool {
            fn in_stmts(stmts: &[Stmt]) -> bool {
                stmts.iter().any(|s| match s {
                    Stmt::For { body, .. } | Stmt::Loop { body } | Stmt::UnsafeBlock { body } => {
                        in_stmts(body)
                    }
                    Stmt::While { body, .. }
                    | Stmt::WhileLet { body, .. }
                    | Stmt::DoWhile { body, .. } => in_stmts(body),
                    Stmt::Expr(e)
                    | Stmt::Let { value: e, .. }
                    | Stmt::Var { value: e, .. }
                    | Stmt::Const { value: e, .. } => in_expr(e),
                    _ => false,
                })
            }
            fn in_expr(e: &Expr) -> bool {
                match e {
                    Expr::Invoke { callee, .. } => {
                        matches!(callee.as_ref(), Expr::Lambda { .. }) || in_expr(callee)
                    }
                    Expr::Block(stmts, tail) => {
                        in_stmts(stmts) || tail.as_deref().map_or(false, in_expr)
                    }
                    _ => false,
                }
            }
            let tokens: Result<Vec<_>, _> = Lexer::new(src).collect();
            let tokens = tokens.expect("lex error");
            let mut parser = Parser::new(tokens).with_source(src);
            let program = parser.parse_program().expect("parse ok");
            program.functions.iter().any(|f| in_stmts(&f.body))
        }
        // 含 break/continue 的 `{ => stmt }()` 不内联，保留 lambda 边界。
        assert!(
            has_lambda_invocation("main() { for (x in 1..10) { { => break } () } }"),
            "含 break 的零参 lambda 调用不应被内联为循环体语句"
        );
        // 正例：普通零参 lambda 仍按既有规则内联。
        assert!(
            !has_lambda_invocation("main() { let a = { => 1 } () }"),
            "普通零参 lambda 调用应内联"
        );
    }

    #[test]
    fn test_w60c_generic_enum_variant_construction_parses() {
        // w60c：`Enum<TypeArgs>.Variant[(args)]`（显式类型实参的泛型枚举变体构造）
        // 须能解析；其语义（变体构造 vs 泛型静态方法）在 CHIR lowering 阶段按
        // enum_defs 判定（避免把 `Klass<Int64>.SCheck(...)` 误判为变体）。
        ok("enum Box2<T> { | Empty | Has(T) }\n\
            main() { let a = Box2<Int64>.Has(3)\n let b = Box2<Int64>.Empty\n a.count() }");
    }

    #[test]
    fn test_w85a_d13_ok_err_explicit_type_args_parse() {
        // w85a(D13)：`Ok<T>(v)` / `Err<T>(v)` 显式类型实参的构造器调用须能解析
        //（与 `Some<T>(v)` 一致；类型实参在此仅作语法接受，值类型由上下文推断）。
        parse_ok_only("enum Res<T> { | Ok(T) | Err(Int64) }\n\
            main() { let a: Res<Int64> = Err<Int64>(20)\n let b = Ok<Int64>(5)\n a.count() + b.count() }");
        parse_ok_only("main() { let x = Err<Int64>(7) }");
    }

    #[test]
    fn test_w21d_unary_newline_separation() {
        // 1.2(8)：一元运算符与其操作数之间不能用换行分隔。
        parse_err_only("main() {\n let a: Int64 = -\n 8\n}");
        parse_err_only("main() {\n let b: Bool = !\n true\n}");
        parse_err_only("main() {\n var i: Int64 = 0\n i\n ++\n}");
        // 同一行的一元运算仍合法。
        parse_ok_only("main() { let a: Int64 = -8\n let b: Bool = !true }");
        parse_ok_only("main() { var i: Int64 = 0; ++i; i++ }");
    }

    #[test]
    fn test_w109c_newline_minus_starts_new_statement() {
        use crate::ast::{BinOp, Expr, Program, Stmt, UnaryOp};
        use crate::lexer::Lexer;
        use crate::parser::Parser;
        // w109c：换行后的前导 `-` 是一元取负**新语句**，不并入上一 let 初始化式。
        // cjc 1.0.5 实测：`let c = 3` 换行 `- 4` ⇒ c 恒为 3，`- 4` 为独立语句
        //（官方正例 04_17_a02_01 `let expr = 1.0` 换行 `-(-expr) is UIntNative` 同）。
        let prog = |src: &str| -> Program {
            let tokens: Result<Vec<_>, _> = Lexer::new(src).collect();
            let tokens = tokens.expect("lex error");
            let mut parser = Parser::new(tokens).with_source(src);
            parser.parse_program().expect("期望解析成功")
        };
        let program = prog("main() { let c = 3\n - 4 }");
        let main = program.functions.iter().find(|f| f.name == "main").expect("main");
        match &main.body[0] {
            Stmt::Let { value, .. } => assert!(
                matches!(value, Expr::Integer(3)),
                "let c 的初始化式应为 3（不被下一行 `- 4` 并入），实际 {:?}",
                value
            ),
            other => panic!("首句应为 let，实际 {:?}", other),
        }
        assert!(
            matches!(
                main.body.get(1),
                Some(Stmt::Expr(Expr::Unary { op: UnaryOp::Neg, .. }))
            ),
            "第二句应为独立的一元取负语句，实际 {:?}",
            main.body.get(1)
        );

        // `+` 无一元前缀形式（cjc 拒绝 `let x = +y`）→ 换行后仍是延续，初始化式为 `1 + 2`。
        let program = prog("main() { let a = 1\n + 2 }");
        let main = program.functions.iter().find(|f| f.name == "main").expect("main");
        match &main.body[0] {
            Stmt::Let { value, .. } => assert!(
                matches!(value, Expr::Binary { op: BinOp::Add, .. }),
                "let a 的初始化式应为 `1 + 2`，实际 {:?}",
                value
            ),
            other => panic!("首句应为 let，实际 {:?}", other),
        }
    }

    #[test]
    fn test_w109c_newline_question_question_rejected() {
        // w109c：换行后的前导 `??` 被 cjc 拒绝（`?` 不能起始语句），CJWasm 同样拒绝。
        parse_err_only("main() { let o = Some(1)\n ?? 0 }");
        // 同一行或行尾 `??` 的合法延续仍接受。
        parse_ok_only("main() { let o = Some(1)\n let c = o ?? 0 }");
    }

    #[test]
    fn test_w21d_quote_requires_parens() {
        // 14(3)：quote 表达式必须以 quote(...) 形式书写。
        parse_err_only("import std.ast.*\nmain() { let t = quote }");
        parse_err_only("import std.ast.*\nmain() { let t = quote{expr} }");
        parse_err_only("import std.ast.*\nmain() { let t = quote[expr] }");
        parse_ok_only("import std.ast.*\nmain() { let t = quote(x + 2) }");
    }
}
