//! 模式解析：parse_pattern、parse_or_pattern、parse_primary_pattern、parse_pattern_fields。

use super::{ParseError, ParseErrorAt, Parser};
use crate::ast::{Expr, Literal, Pattern};
use crate::lexer::{StringOrInterpolated, Token};

impl Parser {
    /// 解析模式
    pub(crate) fn parse_pattern(&mut self) -> Result<Pattern, ParseErrorAt> {
        self.parse_or_pattern()
    }

    /// 解析 or 模式 (1 | 2 | 3)
    pub(crate) fn parse_or_pattern(&mut self) -> Result<Pattern, ParseErrorAt> {
        let mut pattern = self.parse_primary_pattern()?;

        while self.check(&Token::Pipe) {
            self.advance();
            let right = self.parse_primary_pattern()?;
            pattern = match pattern {
                Pattern::Or(mut patterns) => {
                    patterns.push(right);
                    Pattern::Or(patterns)
                }
                _ => Pattern::Or(vec![pattern, right]),
            };
        }

        Ok(pattern)
    }

    /// b139b：嵌套位置的模式（元组元素 / 变体载荷 / 结构体字段）。
    /// cjc 1.0.5 实测：`|` 只能出现在 match case 模式顶层，嵌套处报
    /// `'|' is not allowed here`（如 `case (1 | 2, _)`、`case Some(1 | 2)`）。
    /// 顶层 `parse_pattern` 仍允许 `|`。
    pub(crate) fn parse_nested_pattern(&mut self) -> Result<Pattern, ParseErrorAt> {
        let pattern = self.parse_primary_pattern()?;
        if self.check(&Token::Pipe) {
            let (s, e) = self.at_prev();
            return Err(ParseErrorAt {
                error: ParseError::Message("'|' is not allowed here".to_string()),
                byte_start: s,
                byte_end: e,
            });
        }
        Ok(pattern)
    }

    /// b139b：cjc 1.0.5 不接受范围模式（`case 1..3` 报
    /// `expected '=>' in case, found '..'`；1.0.5 无范围模式语法）。
    /// 递归检测（含元组/变体载荷/结构体字段内的范围模式）。
    pub(crate) fn pattern_contains_range(p: &Pattern) -> bool {
        match p {
            Pattern::Range { .. } => true,
            Pattern::Tuple(ps) | Pattern::Or(ps) => {
                ps.iter().any(Self::pattern_contains_range)
            }
            Pattern::Variant {
                payload: Some(inner),
                ..
            } => Self::pattern_contains_range(inner),
            Pattern::Struct { fields, .. } => {
                fields.iter().any(|(_, q)| Self::pattern_contains_range(q))
            }
            _ => false,
        }
    }

    /// 解析基础模式（含字面量常量模式后的比较守卫，如 case b'0' <= c && c <= b'9'）
    pub(crate) fn parse_primary_pattern(&mut self) -> Result<Pattern, ParseErrorAt> {
        let pattern = self.parse_primary_pattern_base()?;
        // 无选择器 match 的常量/表达式守卫：字面量开头后接比较/逻辑运算
        if let Pattern::Literal(ref lit) = pattern {
            if matches!(
                self.peek(),
                Some(Token::Lt)
                    | Some(Token::Gt)
                    | Some(Token::LtEq)
                    | Some(Token::GtEq)
                    | Some(Token::Eq)
                    | Some(Token::NotEq)
                    | Some(Token::AndAnd)
                    | Some(Token::OrOr)
            ) {
                let base = match lit {
                    Literal::Integer(n) => Expr::Integer(*n),
                    Literal::Float(f) => Expr::Float(*f),
                    Literal::Bool(b) => Expr::Bool(*b),
                    Literal::String(s) => Expr::String(s.clone()),
                    Literal::Rune(c) => Expr::Rune(*c),
                };
                let full = self.parse_guard_binary_rest(base)?;
                return Ok(Pattern::Guard(Box::new(full)));
            }
        }
        Ok(pattern)
    }

    /// 解析基础模式（不含顶层守卫转换）
    fn parse_primary_pattern_base(&mut self) -> Result<Pattern, ParseErrorAt> {
        // 前置小数点浮点模式 `.8`（词法层拆成 Dot + 数字）
        if self.check(&Token::Dot) {
            if let Some((value, _suf)) = self.try_leading_dot_float() {
                return Ok(Pattern::Literal(Literal::Float(value)));
            }
        }
        match self.peek() {
            // 浮点常量模式（Float64/Float32）
            Some(Token::Float(_))
            | Some(Token::Float64Suffix(_))
            | Some(Token::Float32(_)) => {
                let value = match self.advance() {
                    Some(Token::Float(f)) | Some(Token::Float64Suffix(f)) => f,
                    Some(Token::Float32(f)) => f as f64,
                    _ => unreachable!(),
                };
                Ok(Pattern::Literal(Literal::Float(value)))
            }
            Some(Token::Underscore) => {
                self.advance();
                // cjc: 支持匿名类型测试模式 case _: Type =>
                if self.check(&Token::Colon) {
                    self.advance();
                    let ty = self.parse_type()?;
                    Ok(Pattern::TypeTest {
                        binding: "_".to_string(),
                        ty,
                    })
                } else {
                    Ok(Pattern::Wildcard)
                }
            }
            Some(Token::Some) => {
                self.advance();
                let payload = if self.check(&Token::LParen) {
                    self.advance();
                    // 支持嵌套模式：Some((x, y)) 或 Some(x)
                    let pattern = self.parse_nested_pattern()?;
                    self.expect(Token::RParen)?;
                    Some(Box::new(pattern))
                } else {
                    None
                };
                Ok(Pattern::Variant {
                    enum_name: "Option".to_string(),
                    variant_name: "Some".to_string(),
                    payload,
                })
            }
            Some(Token::None) => {
                self.advance();
                Ok(Pattern::Variant {
                    enum_name: "Option".to_string(),
                    variant_name: "None".to_string(),
                    payload: None,
                })
            }
            Some(Token::Ok) => {
                self.advance();
                let payload = if self.check(&Token::LParen) {
                    self.advance();
                    let pattern = self.parse_nested_pattern()?;
                    self.expect(Token::RParen)?;
                    Some(Box::new(pattern))
                } else {
                    None
                };
                Ok(Pattern::Variant {
                    enum_name: "Result".to_string(),
                    variant_name: "Ok".to_string(),
                    payload,
                })
            }
            Some(Token::Err) => {
                self.advance();
                let payload = if self.check(&Token::LParen) {
                    self.advance();
                    let pattern = self.parse_nested_pattern()?;
                    self.expect(Token::RParen)?;
                    Some(Box::new(pattern))
                } else {
                    None
                };
                Ok(Pattern::Variant {
                    enum_name: "Result".to_string(),
                    variant_name: "Err".to_string(),
                    payload,
                })
            }
            Some(Token::Integer(n))
            | Some(Token::IntegerRadix(n))
            | Some(Token::IntegerSuffixed((n, _))) => {
                let n = *n;
                let suffix = match self.peek() {
                    Some(Token::IntegerSuffixed((_, s))) => Some(*s),
                    _ => None,
                };
                self.advance();
                if self.check(&Token::DotDot) || self.check(&Token::DotDotEq) {
                    let inclusive = self.check(&Token::DotDotEq);
                    self.advance();
                    if let Some(Token::Integer(end))
                    | Some(Token::IntegerRadix(end))
                    | Some(Token::IntegerSuffixed((end, _))) =
                        self.advance()
                    {
                        return Ok(Pattern::Range {
                            start: Literal::Integer(n),
                            end: Literal::Integer(end),
                            inclusive,
                        });
                    }
                }
                // 4.4.1.4(5)：记录顶层元组模式元素的整数字面量后缀，供
                // parse_match_arms 与选择子元组元素类型比对。
                if self.pattern_tuple_depth == 1 {
                    self.pattern_int_suffixes.push(suffix);
                }
                Ok(Pattern::Literal(Literal::Integer(n)))
            }
            Some(Token::ByteLit(b)) => {
                let b = *b;
                self.advance();
                Ok(Pattern::Literal(Literal::Integer(b as i64)))
            }
            // w133a：单引号字符模式是 1 字符 String 模式（cjc 1.0.5），与 `r'a'`
            // （RuneLit → Literal::Rune）可区分：String 选择子下 `case r'a'` 被拒收。
            Some(Token::CharLit(c)) => {
                let c = *c;
                self.advance();
                Ok(Pattern::Literal(Literal::String(c.to_string())))
            }
            Some(Token::RuneLit(c)) => {
                let c = *c;
                self.advance();
                Ok(Pattern::Literal(Literal::Rune(c)))
            }
            Some(Token::True) => {
                self.advance();
                Ok(Pattern::Literal(Literal::Bool(true)))
            }
            Some(Token::False) => {
                self.advance();
                Ok(Pattern::Literal(Literal::Bool(false)))
            }
            Some(Token::StringLit(s)) | Some(Token::BacktickStringLit(s)) => {
                let s_str = match s.clone() {
                    StringOrInterpolated::Plain(s) => s,
                    StringOrInterpolated::Interpolated(_) => {
                        let (byte_start, byte_end) = self.at_prev();
                        return Err(ParseErrorAt {
                            error: ParseError::UnexpectedToken(
                                Token::StringLit(s.clone()),
                                "模式中不支持字符串插值".to_string(),
                            ),
                            byte_start,
                            byte_end,
                        });
                    }
                };
                self.advance();
                Ok(Pattern::Literal(Literal::String(s_str)))
            }
            Some(Token::MultiLineStringLit(s)) => {
                let s = match s.clone() {
                    StringOrInterpolated::Plain(t) => t,
                    StringOrInterpolated::Interpolated(parts) => parts
                        .iter()
                        .map(|p| match p {
                            crate::lexer::StringPart::Literal(t) => t.clone(),
                            crate::lexer::StringPart::Interpolation(t) => format!("${{{}}}", t),
                        })
                        .collect::<String>(),
                };
                self.advance();
                Ok(Pattern::Literal(Literal::String(s)))
            }
            Some(Token::RawStringLit(s)) | Some(Token::HashRawStringLit(s)) | Some(Token::SingleQuoteStringLit(s)) => {
                let s = s.clone();
                self.advance();
                Ok(Pattern::Literal(Literal::String(s)))
            }
            Some(Token::Break) => {
                self.advance();
                Ok(Pattern::Binding("break".to_string()))
            }
            Some(Token::Continue) => {
                self.advance();
                Ok(Pattern::Binding("continue".to_string()))
            }
            Some(Token::Ident(name)) => {
                let name = name.clone();
                self.advance();
                let looks_like_type = name
                    .chars()
                    .next()
                    .map(|c| c.is_uppercase())
                    .unwrap_or(false);
                if looks_like_type && self.check(&Token::Dot) {
                    if let Some(Token::Ident(_)) = self.peek_next() {
                        self.advance();
                        let variant = match self.advance() {
                            Some(Token::Ident(v)) => v.clone(),
                            _ => unreachable!(),
                        };
                        if self.check(&Token::LParen) {
                            self.advance();
                            // 支持嵌套模式
                            if self.check(&Token::RParen) {
                                // 无参数变体
                                self.advance();
                                return Ok(Pattern::Variant {
                                    enum_name: name,
                                    variant_name: variant,
                                    payload: None,
                                });
                            }

                            // 解析一个或多个模式（逗号分隔，多个时包成 Tuple）
                            let first = self.parse_nested_pattern()?;
                            let payload = if self.check(&Token::Comma) {
                                let mut patterns = vec![first];
                                while self.check(&Token::Comma) {
                                    self.advance();
                                    patterns.push(self.parse_nested_pattern()?);
                                }
                                Pattern::Tuple(patterns)
                            } else {
                                first
                            };
                            self.expect(Token::RParen)?;
                            return Ok(Pattern::Variant {
                                enum_name: name,
                                variant_name: variant,
                                payload: Some(Box::new(payload)),
                            });
                        } else {
                            return Ok(Pattern::Variant {
                                enum_name: name,
                                variant_name: variant,
                                payload: None,
                            });
                        }
                    }
                }
                if self.check(&Token::LBrace) {
                    self.advance();
                    let fields = self.parse_pattern_fields()?;
                    self.expect(Token::RBrace)?;
                    Ok(Pattern::Struct { name, fields })
                } else if self.check(&Token::Colon) {
                    self.advance();
                    let ty = self.parse_type()?;
                    Ok(Pattern::TypeTest { binding: name, ty })
                } else if self.check(&Token::Dot) {
                    // w173a：跨包限定模式 `pkg.Type.Variant[(payload)]` /
                    // `pkg.Type { field, ... }`（首段小写包标识符，次段大写类型名）。
                    // 此前这类模式整体退化为 `Pattern::Guard(MethodCall/Field)`，
                    // 使跨包同名枚举/结构体的模式匹配永不命中。仅在形态确为
                    // `.Type.Variant` / `.Type {` 时接管，其余 `.` 形态保持原 Guard。
                    let second_ty = match self.peek_next() {
                        Some(Token::Ident(s))
                            if s.chars().next().map_or(false, |c| c.is_ascii_uppercase()) =>
                        {
                            Some(s.clone())
                        }
                        _ => None,
                    };
                    if let Some(second) = second_ty {
                        let qual = format!("{}.{}", name, second);
                        if matches!(self.peek_at(2), Some(Token::Dot)) {
                            let variant_kw = match self.peek_at(3) {
                                Some(Token::Ident(v)) => Some(v.clone()),
                                Some(Token::None) => Some("None".to_string()),
                                Some(Token::Some) => Some("Some".to_string()),
                                Some(Token::Ok) => Some("Ok".to_string()),
                                Some(Token::Err) => Some("Err".to_string()),
                                _ => None,
                            };
                            if let Some(variant) = variant_kw {
                                self.advance(); // .
                                self.advance(); // Type
                                self.advance(); // .
                                self.advance(); // Variant
                                let payload = if self.check(&Token::LParen) {
                                    self.advance();
                                    if self.check(&Token::RParen) {
                                        self.advance();
                                        None
                                    } else {
                                        let first = self.parse_nested_pattern()?;
                                        let pat = if self.check(&Token::Comma) {
                                            let mut ps = vec![first];
                                            while self.check(&Token::Comma) {
                                                self.advance();
                                                ps.push(self.parse_nested_pattern()?);
                                            }
                                            Pattern::Tuple(ps)
                                        } else {
                                            first
                                        };
                                        self.expect(Token::RParen)?;
                                        Some(Box::new(pat))
                                    }
                                } else {
                                    None
                                };
                                return Ok(Pattern::Variant {
                                    enum_name: qual,
                                    variant_name: variant,
                                    payload,
                                });
                            }
                        }
                        if matches!(self.peek_at(2), Some(Token::LBrace)) {
                            self.advance(); // .
                            self.advance(); // Type
                            self.expect(Token::LBrace)?;
                            let fields = self.parse_pattern_fields()?;
                            self.expect(Token::RBrace)?;
                            return Ok(Pattern::Struct { name: qual, fields });
                        }
                    }
                    let base = Expr::Var(name.clone());
                    let postfix_expr = self.parse_postfix_from_expr(base)?;
                    let full_expr = self.parse_guard_binary_rest(postfix_expr)?;
                    return Ok(Pattern::Guard(Box::new(full_expr)));
                } else if matches!(
                    self.peek(),
                    Some(Token::Lt)
                        | Some(Token::Gt)
                        | Some(Token::LtEq)
                        | Some(Token::GtEq)
                        | Some(Token::Eq)
                        | Some(Token::NotEq)
                ) {
                    // 无选择器 match 的表达式模式：case score < 60 =>
                    let base = Expr::Var(name.clone());
                    let full_expr = self.parse_guard_binary_rest(base)?;
                    Ok(Pattern::Guard(Box::new(full_expr)))
                } else if self.check(&Token::LParen) {
                    // 构造器/变体模式 Name(...)（仓颉枚举变体名可为小写，如 case add(y, m)）
                    self.advance();
                    let payload = if self.check(&Token::RParen) {
                        None
                    } else {
                        // cjc: 变体可以有多个关联值，如 Short(r, _) 或 Full(s, r, _, _)
                        let first = self.parse_nested_pattern()?;
                        if self.check(&Token::Comma) {
                            let mut patterns = vec![first];
                            while self.check(&Token::Comma) {
                                self.advance();
                                patterns.push(self.parse_nested_pattern()?);
                            }
                            Some(Box::new(Pattern::Tuple(patterns)))
                        } else {
                            Some(Box::new(first))
                        }
                    };
                    self.expect(Token::RParen)?;
                    Ok(Pattern::Variant {
                        enum_name: String::new(),
                        variant_name: name,
                        payload,
                    })
                } else {
                    Ok(Pattern::Binding(name))
                }
            }
            Some(Token::LParen) => {
                // w239a：无选择器 match 的布尔表达式分支，条件以括号开头，如
                // `case (a == b && c == d) || (e) =>`（官方 math/math_funcs.cj）。
                // 模式语法中括号内不会出现比较/逻辑运算符，故先做 token 扫描，
                // 判定为布尔表达式时整体按表达式解析并落为 Guard。
                if self.paren_case_is_bool_expr() {
                    let expr = self.parse_expr()?;
                    return Ok(Pattern::Guard(Box::new(expr)));
                }
                self.advance();
                let mut patterns = Vec::new();
                self.pattern_tuple_depth += 1;
                if !self.check(&Token::RParen) {
                    loop {
                        patterns.push(self.parse_nested_pattern()?);
                        if !self.check(&Token::Comma) {
                            break;
                        }
                        self.advance();
                    }
                }
                self.pattern_tuple_depth -= 1;
                self.expect(Token::RParen)?;
                Ok(Pattern::Tuple(patterns))
            }
            Some(tok) => self.bail_at(
                ParseError::UnexpectedToken(tok.clone(), "模式".to_string()),
                self.at_prev(),
            ),
            None => self.bail_at(ParseError::UnexpectedEof, self.at_prev()),
        }
    }

    /// w239a：判断以 `(` 开头的 match case 是布尔表达式而非元组/构造模式。
    /// 无选择器 match 允许 `case <布尔表达式> =>`（官方 math/math_funcs.cj 的
    /// `case (y == Int8.Min && x == 0) || ... =>`）。模式语法里括号内不会出现
    /// 比较/逻辑运算符，因此扫描第一个括号组：组内 depth==1 处出现比较/逻辑
    /// 运算符，或组后紧跟 `&&`/`||`/比较运算，即判定为表达式。
    /// 泛型实参 `<T>`（如 `Foo<Int64>(x)`）通过「`>` 后紧跟 `(`」排除。
    fn paren_case_is_bool_expr(&self) -> bool {
        debug_assert!(matches!(self.peek(), Some(Token::LParen)));
        let mut depth = 0i32;
        let mut angle = 0i32;
        let mut close_off: Option<usize> = None;
        for i in 0..self.tokens.len().saturating_sub(self.pos) {
            let Some(tok) = self.peek_at(i) else { break };
            match tok {
                Token::LParen => depth += 1,
                Token::RParen => {
                    depth -= 1;
                    if depth == 0 {
                        close_off = Some(i);
                        break;
                    }
                }
                Token::Lt if depth == 1 => {
                    // 泛型实参序列 `Foo<...>(`：找到配对的 `>` 且其后为 `(` 时按泛型
                    // 跳过；否则视为小于号（布尔比较）。
                    let mut j = i + 1;
                    let mut adepth = 1i32;
                    let mut generic = false;
                    while let Some(inner) = self.peek_at(j) {
                        match inner {
                            Token::Lt => adepth += 1,
                            Token::Gt => {
                                adepth -= 1;
                                if adepth == 0 {
                                    generic = matches!(self.peek_at(j + 1), Some(Token::LParen));
                                    break;
                                }
                            }
                            Token::RParen | Token::Semicolon => break,
                            _ => {}
                        }
                        j += 1;
                    }
                    if generic {
                        angle += 1;
                    } else {
                        return true;
                    }
                }
                Token::Gt if depth == 1 => {
                    if angle > 0 {
                        angle -= 1;
                    } else {
                        return true;
                    }
                }
                Token::Eq
                | Token::NotEq
                | Token::LtEq
                | Token::GtEq
                | Token::AndAnd
                | Token::OrOr
                    if depth == 1 =>
                {
                    return true
                }
                _ => {}
            }
        }
        // 括号组后仍可继续布尔运算：`case (x) && y =>`、`case (x) == y =>` 等。
        if let Some(off) = close_off {
            if matches!(
                self.peek_at(off + 1),
                Some(
                    Token::AndAnd
                        | Token::OrOr
                        | Token::Eq
                        | Token::NotEq
                        | Token::Lt
                        | Token::Gt
                        | Token::LtEq
                        | Token::GtEq
                        | Token::QuestionQuestion
                        | Token::Pipeline
                )
            ) {
                return true;
            }
        }
        false
    }

    /// 解析结构体解构字段
    pub(crate) fn parse_pattern_fields(&mut self) -> Result<Vec<(String, Pattern)>, ParseErrorAt> {
        let mut fields = Vec::new();
        if self.check(&Token::RBrace) {
            return Ok(fields);
        }

        loop {
            let name = match self.advance() {
                Some(Token::Ident(name)) => name,
                Some(tok) => {
                    eprintln!(
                        "DEBUG pattern parse_struct_fields: unexpected token {:?}",
                        tok
                    );
                    return self.bail(ParseError::UnexpectedToken(tok, "字段名".to_string()));
                }
                None => return self.bail(ParseError::UnexpectedEof),
            };

            let pattern = if self.check(&Token::Colon) {
                self.advance();
                self.parse_nested_pattern()?
            } else {
                Pattern::Binding(name.clone())
            };

            fields.push((name, pattern));

            if !self.check(&Token::Comma) {
                break;
            }
            self.advance();
        }

        Ok(fields)
    }
}

#[cfg(test)]
mod pattern_tests {
    use crate::pipeline::parse_source;

    fn ok(src: &str) {
        if let Err(e) = parse_source(src) {
            panic!("parse failed: {}\nsource:\n{}", e, src);
        }
    }

    #[test]
    fn test_constant_guard_pattern() {
        ok(r#"
func unhex(c: Byte): Byte {
    match {
        case b'0' <= c && c <= b'9' => c - b'0'
        case b'a' <= c && c <= b'f' => c - b'a' + 10
        case _ => 0
    }
}
main() {}
"#);
    }

    #[test]
    fn test_lowercase_variant_pattern() {
        ok(r#"
enum Math {
    | add(Int64, Int64)
    | mul(Int64, Int64)
}
func doMath(p: Math) {
    match (p) {
        case add(y, m) => y + m
        case mul(y, m) => y * m
    }
}
main() {}
"#);
    }
}
