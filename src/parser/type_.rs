//! 类型解析：parse_type、parse_base_type、类型参数与 where 子句。

use super::{ParseError, ParseErrorAt, Parser};
use crate::ast::{Type, TypeConstraint};
use crate::lexer::Token;

impl Parser {
    /// 判断 token 是否为类型的有效起始（避免将 n < 10 的 < 误解析为类型实参）
    pub(crate) fn is_type_start(t: &Token) -> bool {
        matches!(
            t,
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
                | Token::TypeVArray
                | Token::TypeThis
                | Token::TypeString
                | Token::TypeArray
                | Token::TypeTuple
                | Token::TypeRange
                | Token::TypeOption
                | Token::TypeResult
                | Token::TypeSlice
                | Token::TypeMap
                | Token::LParen
                | Token::Question
                | Token::Ident(_)
        )
    }

    /// 解析可选类型实参 <Type1, Type2, ...>，用于调用与实例化
    pub(crate) fn parse_opt_type_args(&mut self) -> Result<Option<Vec<Type>>, ParseErrorAt> {
        if !self.check(&Token::Lt) {
            return Ok(None);
        }
        if !self.peek_next().map(Self::is_type_start).unwrap_or(false) {
            return Ok(None);
        }
        if let Some(Token::Ident(_)) = self.peek_next() {
            if !matches!(self.peek_at(2), Some(Token::Gt | Token::Comma | Token::Lt)) {
                return Ok(None);
            }
        }
        self.advance();
        let mut args = Vec::new();
        loop {
            // VArray 表达式中的长度实参 `$N`（如 VArray<Int64, $5>）
            if self.check(&Token::Dollar) {
                self.advance();
                let len = match self.advance() {
                    Some(Token::Integer(n))
                    | Some(Token::IntegerRadix(n))
                    | Some(Token::IntegerSuffixed((n, _))) => n,
                    Some(tok) => {
                        return self.bail(ParseError::UnexpectedToken(
                            tok,
                            "VArray 长度".to_string(),
                        ))
                    }
                    None => return self.bail(ParseError::UnexpectedEof),
                };
                args.push(Type::TypeParam(format!("${}", len)));
            } else {
                args.push(self.parse_type()?);
            }
            if self.check(&Token::Comma) {
                self.advance();
            } else if self.check(&Token::Gt) {
                self.advance();
                break;
            } else if self.check(&Token::Shr) {
                self.advance();
                self.pushback = Some(Token::Gt);
                break;
            } else {
                return self.bail(ParseError::UnexpectedToken(
                    self.peek().cloned().unwrap_or(Token::Comma),
                    "`,` 或 `>`".to_string(),
                ));
            }
        }
        Ok(Some(args))
    }

    /// 解析泛型类型参数列表 <T, U, ...> 或 <T: Bound1 & Bound2, U: Bound3, ...>
    pub(crate) fn parse_type_params_with_constraints(
        &mut self,
    ) -> Result<(Vec<String>, Vec<TypeConstraint>), ParseErrorAt> {
        if !self.check(&Token::Lt) {
            return Ok((Vec::new(), Vec::new()));
        }
        self.advance();
        let mut params = Vec::new();
        let mut constraints = Vec::new();
        loop {
            // w88d(D3)：泛型形参名允许上下文关键字（cjc 1.0.5 实测
            // `class Box<open>` 合法）。经 advance_ident 统一接受。
            let p = match self.advance_ident() {
                Some(n) => n,
                None => {
                    return match self.peek().cloned() {
                        Some(tok) => self.bail(ParseError::UnexpectedToken(tok, "类型参数名".to_string())),
                        None => self.bail(ParseError::UnexpectedEof),
                    }
                }
            };
            if self.check(&Token::Colon) || self.check(&Token::SubType) {
                self.advance();
                let mut bounds = Vec::new();
                loop {
                    let bound = match self.advance() {
                        Some(Token::Ident(n)) => n,
                        Some(tok) => {
                            return self
                                .bail(ParseError::UnexpectedToken(tok, "约束接口名".to_string()))
                        }
                        None => return self.bail(ParseError::UnexpectedEof),
                    };
                    bounds.push(bound);
                    if self.check(&Token::And) {
                        self.advance();
                    } else {
                        break;
                    }
                }
                let bound_count = bounds.len();
                constraints.push(TypeConstraint {
                    param: p.clone(),
                    bounds,
                    bound_args: vec![Vec::new(); bound_count],
                });
            }
            params.push(p);
            if self.check(&Token::Comma) {
                self.advance();
            } else if self.check(&Token::Gt) {
                self.advance();
                break;
            } else {
                return self.bail(ParseError::UnexpectedToken(
                    self.peek().cloned().unwrap_or(Token::Comma),
                    "`,` 或 `>`".to_string(),
                ));
            }
        }
        Ok((params, constraints))
    }

    /// 解析泛型类型参数列表 <T, U, ...>（不解析约束）
    pub(crate) fn parse_type_params(&mut self) -> Result<Vec<String>, ParseErrorAt> {
        let (params, _) = self.parse_type_params_with_constraints()?;
        Ok(params)
    }

    /// 解析 where 子句：where T: Bound1 & Bound2, U: Bound3
    pub(crate) fn parse_where_clause(&mut self) -> Result<Vec<TypeConstraint>, ParseErrorAt> {
        if !matches!(self.peek(), Some(Token::Where)) {
            return Ok(Vec::new());
        }
        self.advance();
        let mut constraints = Vec::new();
        loop {
            // w88d(D3)：where 子句的泛型形参名同样允许上下文关键字。
            let param = match self.advance_ident() {
                Some(n) => n,
                None => {
                    return match self.peek().cloned() {
                        Some(tok) => self.bail(ParseError::UnexpectedToken(tok, "类型参数名".to_string())),
                        None => self.bail(ParseError::UnexpectedEof),
                    }
                }
            };
            // 9.2(11)：where 子句的约束必须使用 `<:`，`:` 不是合法写法（方言亦不接受）。
            if !self.check(&Token::SubType) {
                return self.bail(ParseError::UnexpectedToken(
                    self.peek().cloned().unwrap_or(Token::Colon),
                    "`<:`".to_string(),
                ));
            }
            self.advance();
            let mut bounds = Vec::new();
            let mut bound_args: Vec<Vec<Type>> = Vec::new();
            loop {
                let bound = match self.advance() {
                    Some(Token::Ident(n)) => n,
                    Some(tok) => {
                        return self
                            .bail(ParseError::UnexpectedToken(tok, "约束接口名".to_string()))
                    }
                    None => return self.bail(ParseError::UnexpectedEof),
                };
                bounds.push(bound);
                let args = if self.check(&Token::Lt) {
                    self.parse_opt_type_args()?.unwrap_or_default()
                } else {
                    Vec::new()
                };
                bound_args.push(args);
                if self.check(&Token::And) {
                    self.advance();
                } else {
                    break;
                }
            }
            constraints.push(TypeConstraint {
                param,
                bounds,
                bound_args,
            });
            if self.check(&Token::Comma) {
                self.advance();
            } else {
                break;
            }
        }
        // 6.1.2.4(3)/9.2：一个声明至多只能有一个 `where` 约束子句；紧随其后的
        // 第二个 `where` 非法（此前被上层 `while Where` 循环静默吞并）。
        if self.check(&Token::Where) {
            return self.bail(ParseError::UnexpectedToken(
                Token::Where,
                "至多一个 where 约束子句".to_string(),
            ));
        }
        Ok(constraints)
    }

    /// 解析类型（含 ?T 前缀和 T? 后缀 → Option<T>）
    pub(crate) fn parse_type(&mut self) -> Result<Type, ParseErrorAt> {
        // 前缀 Option 简写：`?T`、`??T`（词法层 `??` 是单个 token）、`???T` 等
        let mut prefix_wraps = 0usize;
        loop {
            if self.check(&Token::Question) {
                self.advance();
                prefix_wraps += 1;
            } else if self.check(&Token::QuestionQuestion) {
                self.advance();
                prefix_wraps += 2;
            } else {
                break;
            }
        }
        let mut ty = self.parse_base_type()?;
        for _ in 0..prefix_wraps {
            ty = Type::Option(Box::new(ty));
        }
        while self.check(&Token::Question) {
            self.advance();
            ty = Type::Option(Box::new(ty));
        }
        while self.check(&Token::Bang) {
            self.advance();
        }
        Ok(ty)
    }

    /// 解析 VArray<T, N> 中的长度实参（编译期常量，如 `4`、`$3`、常量名或简单常量表达式）。
    ///
    /// 兼容优先：只提取可直接识别的单个整数字面量（可带 `$` 前缀），其余常量表达式
    /// token 全部消费但不求值，返回 None。调用返回后当前 token 停在顶层 `,`/`>`/`>>`。
    pub(crate) fn parse_varray_len(&mut self) -> Result<Option<i64>, ParseErrorAt> {
        let mut value = None;
        if self.check(&Token::Dollar) {
            self.advance();
        }
        // 2.1.12(5)：VArray 的长度必须为非负整数常量。
        if self.check(&Token::Minus)
            && matches!(
                self.peek_next(),
                Some(Token::Integer(_))
                    | Some(Token::IntegerRadix(_))
                    | Some(Token::IntegerSuffixed(_))
            )
        {
            return self.bail(ParseError::UnexpectedToken(
                Token::Minus,
                "VArray 长度不能为负数（2.1.12(5)）".to_string(),
            ));
        }
        // 仅当恰好是一个整数字面量时才记录长度值
        if let Some(Token::Integer(n))
        | Some(Token::IntegerRadix(n))
        | Some(Token::IntegerSuffixed((n, _))) = self.peek().cloned()
        {
            let is_single_literal = matches!(
                self.peek_at(1),
                Some(Token::Comma | Token::Gt | Token::Shr)
            );
            if is_single_literal {
                value = Some(n);
            }
        }
        // 消费剩余常量表达式 token（跟踪 (), [], {} 嵌套）
        let mut depth: i32 = 0;
        loop {
            match self.peek() {
                None => return self.bail(ParseError::UnexpectedEof),
                Some(Token::Comma) | Some(Token::Gt) if depth == 0 => break,
                Some(Token::Shr) | Some(Token::GtEq) if depth == 0 => break,
                Some(tok) => {
                    match tok {
                        Token::LParen | Token::LBracket | Token::LBrace => depth += 1,
                        Token::RParen | Token::RBracket | Token::RBrace => {
                            if depth > 0 {
                                depth -= 1;
                            }
                        }
                        _ => {}
                    }
                    self.advance();
                }
            }
        }
        Ok(value)
    }

    /// 解析基础类型（不含 ? ! 后缀）
    pub(crate) fn parse_base_type(&mut self) -> Result<Type, ParseErrorAt> {
        // w88d(D3)：上下文关键字（修饰符）作类型名——泛型形参名 `<open>` 的类型
        // 引用（如 `let v: open` / `func get(): open`）。规范化为标识符 token 后
        // 交回下方 Ident 分支（按 current_type_params/别名/限定名复用同一逻辑）。
        if crate::parser::is_modifier_keyword_token(self.peek()) {
            if let Some(name) = self.advance_ident() {
                self.pushback = Some(Token::Ident(name));
            }
        }
        match self.advance() {
            Some(Token::TypeInt8) => Ok(Type::Int8),
            Some(Token::TypeInt16) => Ok(Type::Int16),
            Some(Token::TypeInt32) => Ok(Type::Int32),
            Some(Token::TypeInt64) => Ok(Type::Int64),
            Some(Token::TypeIntNative) => Ok(Type::IntNative),
            Some(Token::TypeUInt8) => Ok(Type::UInt8),
            Some(Token::TypeUInt16) => Ok(Type::UInt16),
            Some(Token::TypeUInt32) => Ok(Type::UInt32),
            Some(Token::TypeUInt64) => Ok(Type::UInt64),
            Some(Token::TypeUIntNative) => Ok(Type::UIntNative),
            Some(Token::TypeFloat16) => Ok(Type::Float16),
            Some(Token::TypeFloat32) => Ok(Type::Float32),
            Some(Token::TypeFloat64) => Ok(Type::Float64),
            Some(Token::TypeRune) => Ok(Type::Rune),
            Some(Token::TypeBool) => Ok(Type::Bool),
            Some(Token::LParen) => {
                let mut types = Vec::new();
                // `CFunc<F>` 的形参位置：拒绝显式 Array（VArray 合法）。
                let saved_ctx = self.cfunc_array_ctx;
                if self.in_cfunc_sig {
                    self.cfunc_array_ctx = 1;
                }
                if !self.check(&Token::RParen) {
                    if matches!(self.peek(), Some(Token::Ident(_)))
                        && matches!(self.peek_next(), Some(Token::Colon))
                    {
                        self.advance();
                        self.advance();
                    }
                    types.push(self.parse_type()?);
                    while self.check(&Token::Comma) {
                        self.advance();
                        if matches!(self.peek(), Some(Token::Ident(_)))
                            && matches!(self.peek_next(), Some(Token::Colon))
                        {
                            self.advance();
                            self.advance();
                        }
                        types.push(self.parse_type()?);
                    }
                }
                self.cfunc_array_ctx = saved_ctx;
                self.expect(Token::RParen)?;
                if self.check(&Token::Arrow) {
                    self.advance();
                    // `CFunc<F>` 的返回位置：Array 与 VArray 均非法。
                    let saved_ret_ctx = self.cfunc_array_ctx;
                    if self.in_cfunc_sig {
                        self.cfunc_array_ctx = 2;
                    }
                    let ret = self.parse_type()?;
                    self.cfunc_array_ctx = saved_ret_ctx;
                    Ok(Type::Function {
                        params: types,
                        ret: Box::new(Some(ret)),
                    })
                } else {
                    if types.len() == 1 {
                        Ok(types.into_iter().next().unwrap())
                    } else {
                        // 记录元组类型：@C 结构体不能作为元组元素（13.1.3.5(5)）。
                        if types.len() > 1 {
                            self.parsed_tuple_types.push(Type::Tuple(types.clone()));
                        }
                        Ok(Type::Tuple(types))
                    }
                }
            }
            Some(Token::TypeNothing) => Ok(Type::Nothing),
            Some(Token::TypeUnit) => Ok(Type::Unit),
            Some(Token::TypeString) => Ok(Type::String),
            Some(Token::TypeArray) => {
                // 13.1.3.2：`CFunc<F>` 的签名中 Array 不是 CType（VArray 才合法）。
                // 二者在 AST 中均降级为 Type::Array，只能在解析时按源级拼写判定。
                if self.cfunc_array_ctx >= 1 {
                    return self.bail(ParseError::UnexpectedToken(
                        Token::TypeArray,
                        "Array 不能用作 CFunc 函数签名的类型（13.1.3.2）".to_string(),
                    ));
                }
                // 裸 Array（无泛型实参）可用于类型别名场景：type Array = Array<Int64>
                if !self.check(&Token::Lt) {
                    if let Some(alias_ty) = self.type_aliases.get("Array").cloned() {
                        return Ok(alias_ty);
                    }
                    return Ok(Type::Struct("Array".to_string(), vec![]));
                }
                self.expect(Token::Lt)?;
                let elem_type = self.parse_type()?;
                self.expect(Token::Gt)?;
                Ok(Type::Array(Box::new(elem_type)))
            }
            // VArray<T, N>：值类型定长数组，兼容优先降级为 Array<T>（N 为编译期常量，仅消费不求值）
            Some(Token::TypeVArray) => {
                // 13.1.3.2：VArray 可作 CFunc 形参，但不能作返回类型。
                if self.cfunc_array_ctx >= 2 {
                    return self.bail(ParseError::UnexpectedToken(
                        Token::TypeVArray,
                        "VArray 不能用作 CFunc 函数签名的返回类型（13.1.3.2）".to_string(),
                    ));
                }
                self.expect(Token::Lt)?;
                let elem_type = self.parse_type()?;
                self.expect(Token::Comma)?;
                let len = self.parse_varray_len()?;
                if self.check(&Token::Gt) {
                    self.advance();
                } else if self.check(&Token::Shr) {
                    self.advance();
                    self.pushback = Some(Token::Gt);
                } else if self.check(&Token::GtEq) {
                    // 无空格写法 `VArray<Int64, $2>=[...]` 词法上是 `>=`，
                    // 拆分为类型实参结束 `>` 与初始化 `=`。
                    self.advance();
                    self.pushback = Some(Token::Assign);
                } else {
                    return self.bail(ParseError::UnexpectedToken(
                        self.peek().cloned().unwrap_or(Token::Gt),
                        "`>`".to_string(),
                    ));
                }
                Ok(Type::VArray(Box::new(elem_type), len))
            }
            Some(Token::TypeTuple) => {
                // 裸 Tuple 用于类型别名场景：type Tuple = (Int64, Int64)
                if !self.check(&Token::Lt) {
                    if let Some(alias_ty) = self.type_aliases.get("Tuple").cloned() {
                        return Ok(alias_ty);
                    }
                    return Ok(Type::Struct("Tuple".to_string(), vec![]));
                }
                self.expect(Token::Lt)?;
                let mut types = Vec::new();
                loop {
                    types.push(self.parse_type()?);
                    if self.check(&Token::Comma) {
                        self.advance();
                    } else if self.check(&Token::Gt) {
                        self.advance();
                        break;
                    } else {
                        return self.bail(ParseError::UnexpectedToken(
                            self.peek().cloned().unwrap_or(Token::Comma),
                            "`,` 或 `>`".to_string(),
                        ));
                    }
                }
                if types.len() > 1 {
                    self.parsed_tuple_types.push(Type::Tuple(types.clone()));
                }
                Ok(Type::Tuple(types))
            }
            Some(Token::TypeRange) => {
                // Range 可以是 Range 或 Range<T>
                if self.check(&Token::Lt) {
                    self.advance();
                    let elem_type = self.parse_type()?;
                    self.expect(Token::Gt)?;
                    Ok(Type::Struct("Range".to_string(), vec![elem_type]))
                } else {
                    Ok(Type::Range)
                }
            }
            Some(Token::TypeThis) => Ok(Type::This), // P2: This 类型
            Some(Token::TypeOption) => {
                self.expect(Token::Lt)?;
                let inner_type = self.parse_type()?;
                self.expect(Token::Gt)?;
                Ok(Type::Option(Box::new(inner_type)))
            }
            Some(Token::TypeResult) => {
                if self.check(&Token::Lt) {
                    self.advance();
                    let ok_type = self.parse_type()?;
                    let err_type = if self.check(&Token::Comma) {
                        self.advance();
                        self.parse_type()?
                    } else {
                        Type::Struct("Exception".to_string(), vec![])
                    };
                    self.expect(Token::Gt)?;
                    Ok(Type::Result(Box::new(ok_type), Box::new(err_type)))
                } else {
                    Ok(Type::Struct("Result".to_string(), vec![]))
                }
            }
            Some(Token::TypeSlice) => {
                self.expect(Token::Lt)?;
                let elem_type = self.parse_type()?;
                self.expect(Token::Gt)?;
                Ok(Type::Slice(Box::new(elem_type)))
            }
            Some(Token::TypeMap) => {
                self.expect(Token::Lt)?;
                let key_type = self.parse_type()?;
                self.expect(Token::Comma)?;
                let val_type = self.parse_type()?;
                self.expect(Token::Gt)?;
                Ok(Type::Map(Box::new(key_type), Box::new(val_type)))
            }
            Some(Token::Ident(name)) => {
                // P1: 检查是否为限定类型 (pkg.Module.Type)
                let mut path = vec![name.clone()];
                while self.check(&Token::Dot) {
                    self.advance();
                    if let Some(Token::Ident(segment)) = self.advance() {
                        path.push(segment);
                    } else {
                        return self.bail(ParseError::UnexpectedToken(
                            self.peek().cloned().unwrap_or(Token::Dot),
                            "标识符".to_string(),
                        ));
                    }
                }

                // 如果有多个路径段，返回限定类型。
                // w124b：限定类型可带类型实参（A.2.4(8) `package11.Class2<IntNative>`）。
                // 本地 AST 的 Qualified 变体不承载类型实参，兼容优先：消费并丢弃
                // 实参列表（解析层放行，单态化仍以末段类型名解析），同时避免把
                // `<` 泄漏到外层导致「语句之间缺少分隔符」。
                if path.len() > 1 {
                    if self.check(&Token::Lt) {
                        self.advance();
                        loop {
                            self.parse_type()?;
                            if self.check(&Token::Comma) {
                                self.advance();
                            } else if self.check(&Token::Gt) {
                                self.advance();
                                break;
                            } else if self.check(&Token::Shr) {
                                self.advance();
                                self.pushback = Some(Token::Gt);
                                break;
                            } else {
                                return self.bail(ParseError::UnexpectedToken(
                                    self.peek().cloned().unwrap_or(Token::Comma),
                                    "`,` 或 `>`".to_string(),
                                ));
                            }
                        }
                    }
                    return Ok(Type::Qualified(path));
                }

                // 单个标识符的处理
                if self.check(&Token::Lt) {
                    self.advance();
                    // `CFunc<F>` 的函数签名内部受 CType 约束（13.1.3.2）。
                    let is_cfunc = name == "CFunc";
                    let saved_cfunc = self.in_cfunc_sig;
                    if is_cfunc {
                        self.in_cfunc_sig = true;
                    }
                    let mut type_args = Vec::new();
                    loop {
                        type_args.push(self.parse_type()?);
                        if self.check(&Token::Comma) {
                            self.advance();
                        } else if self.check(&Token::Gt) {
                            self.advance();
                            break;
                        } else if self.check(&Token::Shr) {
                            self.advance();
                            self.pushback = Some(Token::Gt);
                            break;
                        } else {
                            self.in_cfunc_sig = saved_cfunc;
                            return self.bail(ParseError::UnexpectedToken(
                                self.peek().cloned().unwrap_or(Token::Comma),
                                "`,` 或 `>`".to_string(),
                            ));
                        }
                    }
                    self.in_cfunc_sig = saved_cfunc;
                    // w174a：泛型类型别名实参化——`type Alias<T> = (T,T)` 之后的
                    // `Alias<Int64>` 按位置替换目标中的 TypeParam 并内联展开为具体
                    // 类型（cjc 1.0.5 实测支持泛型别名；此前一律落为
                    // `Struct("Alias", [Int64])`，实参化与目标展开均丢失）。
                    if let Some(expanded) = self.expand_generic_alias(&name, &type_args) {
                        return Ok(expanded);
                    }
                    Ok(Type::Struct(name, type_args))
                } else if self.current_type_params.contains(&name) {
                    Ok(Type::TypeParam(name))
                } else if let Some(alias_ty) = self.type_aliases.get(&name).cloned() {
                    Ok(alias_ty)
                } else if name == "Int" {
                    // w156e：`Int` 是 std.core 的内建类型别名（`type Int = Int64`，
                    // 2.1.1(19)），WASM 表示为 i64。此前落到 `Struct("Int", [])`
                    // → to_wasm I32，大值静默截断（`let v: Int = 5000000000`
                    // 打印 705032704）。在此归一化使所有经 parse_type 的类型位置
                    // （形参/字段/局部/泛型实参/`as`/`is`）一致落到 Int64。
                    // 用户 `type Int = ...` 别名已在上一分支优先解析。
                    Ok(Type::Int64)
                } else if name == "UInt" {
                    Ok(Type::UInt64)
                } else {
                    Ok(Type::Struct(name, vec![]))
                }
            }
            Some(tok) => self.bail_at(
                ParseError::UnexpectedToken(tok, "类型".to_string()),
                self.at_prev(),
            ),
            None => self.bail_at(ParseError::UnexpectedEof, self.at_prev()),
        }
    }

    /// w174a：泛型别名实参化展开。
    ///
    /// 声明处把形参表以保留键 `name\u{1}P1\u{2}P2...` 登记进 `type_aliases`
    /// （值仍为目标类型，其中形参以 `Type::TypeParam` 表示）。使用处
    /// `Alias<A1, A2>` 命中该键且实参数与形参数一致时，按位置替换目标中的
    /// TypeParam 并内联返回具体类型；未命中/元数不符则返回 None（调用方维持
    /// 既有 `Type::Struct(name, args)` 路径，零行为变化）。
    fn expand_generic_alias(&self, name: &str, args: &[Type]) -> Option<Type> {
        let prefix = format!("{}\u{1}", name);
        for (key, target) in self.type_aliases.iter() {
            let Some(rest) = key.strip_prefix(&prefix) else {
                continue;
            };
            let params: Vec<&str> = rest.split('\u{2}').collect();
            if params.is_empty() || params.len() != args.len() {
                continue;
            }
            let subst: std::collections::HashMap<String, Type> = params
                .iter()
                .map(|p| p.to_string())
                .zip(args.iter().cloned())
                .collect();
            return Some(Self::subst_type_params(target, &subst));
        }
        None
    }

    /// w174a：按 `TypeParam(name) → 实参` 映射递归替换类型变量。
    fn subst_type_params(t: &Type, subst: &std::collections::HashMap<String, Type>) -> Type {
        use Type::*;
        match t {
            TypeParam(n) => subst.get(n).cloned().unwrap_or_else(|| t.clone()),
            Array(x) => Array(Box::new(Self::subst_type_params(x, subst))),
            VArray(x, n) => VArray(Box::new(Self::subst_type_params(x, subst)), *n),
            Struct(n, xs) => Struct(
                n.clone(),
                xs.iter().map(|x| Self::subst_type_params(x, subst)).collect(),
            ),
            Tuple(xs) => Tuple(
                xs.iter()
                    .map(|x| Self::subst_type_params(x, subst))
                    .collect(),
            ),
            Function { params, ret } => Function {
                params: params
                    .iter()
                    .map(|x| Self::subst_type_params(x, subst))
                    .collect(),
                ret: Box::new(
                    ret.as_ref()
                        .as_ref()
                        .map(|r| Self::subst_type_params(r, subst)),
                ),
            },
            Option(x) => Option(Box::new(Self::subst_type_params(x, subst))),
            Result(a, b) => Result(
                Box::new(Self::subst_type_params(a, subst)),
                Box::new(Self::subst_type_params(b, subst)),
            ),
            Slice(x) => Slice(Box::new(Self::subst_type_params(x, subst))),
            Map(a, b) => Map(
                Box::new(Self::subst_type_params(a, subst)),
                Box::new(Self::subst_type_params(b, subst)),
            ),
            _ => t.clone(),
        }
    }
}
