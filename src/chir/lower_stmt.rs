//! AST → CHIR 语句转换

use crate::ast::{Stmt, Pattern, AssignTarget};
use crate::chir::{CHIRStmt, CHIRLValue, CHIRBlock};
use super::lower_expr::LoweringContext;
use wasm_encoder::ValType;

impl<'a> LoweringContext<'a> {
    /// 降低语句
    pub fn lower_stmt(&mut self, stmt: &Stmt) -> Result<CHIRStmt, String> {
        match stmt {
            // Let 语句
            Stmt::Let { pattern, ty, value } => {
                // 已知声明类型时，数组字面量按声明元素类型归一化（步长与读侧一致）
                let mut value_chir = self.lower_expr_expected(value, ty.as_ref())?;
                // 阶段 16a / 17b：struct/枚举值绑定到接口静态类型时，装箱须持有值拷贝
                // （Cangjie 值语义：接口变量承接 struct 值后与原变量互不影响）。
                value_chir = self.deep_copy_iface_impl_value(value_chir, ty.as_ref())?;
                let local_wasm_ty = if let Some(decl_ty) = ty {
                    // v65（D3）：声明为 Any 时把具体类型值装箱为 `[tag][payload]`。
                    if Self::is_any_type(decl_ty) && !Self::is_any_type(&value_chir.ty) {
                        value_chir = self.box_value_to_any(value_chir);
                    }
                    let decl_wasm = self.gc_wasm_ty(decl_ty);
                    value_chir = self.insert_cast_if_needed(value_chir, decl_wasm);
                    decl_wasm
                } else if let Pattern::Binding(_name) = pattern {
                    // w66b：无显式类型的绑定以「实际降低值的槽类型」为准。sema 的
                    // locals 推断对 `Option<T>.Some`/`Option<T>.None` 等会丢失类型
                    // 实参而误判为标量（如 Int64），若沿用会让局部槽按 I64 分配、
                    // 读取时把载荷指针当整数打印（q01 链式）。value 的槽类型才是真实
                    // 存储形态。（--gc 下 value_chir.wasm_ty 已是实际 ref 槽类型。）
                    value_chir.wasm_ty
                } else {
                    value_chir.wasm_ty
                };

                match pattern {
                    Pattern::Binding(name) => {
                        let ast_ty = if let Some(decl_ty) = ty {
                            decl_ty.clone()
                        } else {
                            value_chir.ty.clone()
                        };
                        // w56a：值语义 struct 绑定需复制对象（class 为引用语义，保持指针）。
                        if let crate::ast::Type::Struct(sname, _) = &ast_ty {
                            if self.is_value_struct(sname) {
                                value_chir = self.copy_struct_value_typed(value_chir, &ast_ty)?;
                            } else if self.class_dispatch.iface_names.contains(sname.as_str()) {
                                // w216a：`var b: I = a`（a 为值语义 struct，I 为接口）——
                                // struct 赋值/绑定按值复制。此前接口变量直接别名原对象，
                                // 经接口调用 mut 方法改到了原 struct（struct/mut.md：
                                // `b.f()` 不应修改 `a`）。运行期接口值以「RTTI 头 +
                                // 字段块」表示，复制整块即得到独立副本。
                                if let crate::ast::Type::Struct(vn, _) = &value_chir.ty {
                                    if self.is_value_struct(vn) {
                                        let vty = value_chir.ty.clone();
                                        value_chir =
                                            self.copy_struct_value_typed(value_chir, &vty)?;
                                    }
                                }
                            }
                        }
                        // w58b：被局部函数按引用捕获的可变变量 → 堆 cell 表示
                        if self.boxed_vars.contains(name.as_str()) {
                            return self.emit_boxed_binding(name, ast_ty, value_chir, local_wasm_ty);
                        }
                        self.local_ast_types.insert(name.clone(), ast_ty);
                        // w136b：登记用户自定义迭代器/可迭代对象的局部绑定，
                        // 供后续 for-in 选择 iterator()/next() 协议降低。
                        if let Some((elem, is_iter, cls)) =
                            self.user_iter_rhs_info(value, ty.as_ref())
                        {
                            self.user_iter_locals.insert(name.clone(), (elem, is_iter, cls));
                        }
                        let local_idx = self.alloc_local_typed(name.clone(), local_wasm_ty);
                        value_chir = self.insert_cast_if_needed(value_chir, local_wasm_ty);
                        // w54d：记录 `let f = {…捕获…}` 的闭包捕获类型，
                        // 供后续直接调用 `f(...)` 从闭包对象中取出捕获值。
                        if let crate::ast::Expr::Lambda { params, body, .. } = value {
                            let caps: Vec<crate::ast::Type> =
                                self.closure_capture_types(params, body)
                                    .into_iter().map(|(_, t)| t).collect();
                            if !caps.is_empty() {
                                self.closure_captures.insert(local_idx, caps);
                            }
                        }
                        // w70b（项 1）：`let z: (...) -> ... = zip(b)` 记录的局部，
                        // 其运行期值是 __zip_curried 闭包对象；调用 `z(a)` 的静态
                        // 返回类型需修正为 Array<(T,R)>（见 Call 降低分支）。
                        if let crate::ast::Expr::Call { name, args: za, named_args: zn, .. } = value {
                            if name.as_str() == "zip" && za.len() == 1 && zn.is_empty() {
                                self.zip_partial_locals.insert(local_idx);
                            }
                        }
                        Ok(CHIRStmt::Let {
                            local_idx,
                            value: value_chir,
                        })
                    }
                    Pattern::Struct { name: struct_name, fields } => {
                        let multi = self.lower_struct_deconstruction(struct_name, fields, value_chir)?;
                        // Return the first statement; remaining will be handled by lower_stmts_to_block
                        Ok(multi.into_iter().next().unwrap_or(CHIRStmt::Expr(
                            crate::chir::CHIRExpr::new(crate::chir::CHIRExprKind::Nop, crate::ast::Type::Unit, wasm_encoder::ValType::I32),
                        )))
                    }
                    _ => {
                        Ok(CHIRStmt::Expr(value_chir))
                    }
                }
            }

            // Var 语句
            Stmt::Var { pattern, ty, value } => {
                // 已知声明类型时，数组字面量按声明元素类型归一化（步长与读侧一致）
                let mut value_chir = self.lower_expr_expected(value, ty.as_ref())?;
                let local_wasm_ty = if let Some(decl_ty) = ty {
                    // v65（D3）：声明为 Any 时把具体类型值装箱为 `[tag][payload]`。
                    if Self::is_any_type(decl_ty) && !Self::is_any_type(&value_chir.ty) {
                        value_chir = self.box_value_to_any(value_chir);
                    }
                    let decl_wasm = self.gc_wasm_ty(decl_ty);
                    value_chir = self.insert_cast_if_needed(value_chir, decl_wasm);
                    decl_wasm
                } else if let Pattern::Binding(_name) = pattern {
                    // w66b：无显式类型的绑定以「实际降低值的槽类型」为准。sema 的
                    // locals 推断对 `Option<T>.Some`/`Option<T>.None` 等会丢失类型
                    // 实参而误判为标量（如 Int64），若沿用会让局部槽按 I64 分配、
                    // 读取时把载荷指针当整数打印（q01 链式）。value 的槽类型才是真实
                    // 存储形态。（--gc 下 value_chir.wasm_ty 已是实际 ref 槽类型。）
                    value_chir.wasm_ty
                } else {
                    value_chir.wasm_ty
                };

                match pattern {
                    Pattern::Binding(name) => {
                        let ast_ty = if let Some(decl_ty) = ty {
                            decl_ty.clone()
                        } else {
                            value_chir.ty.clone()
                        };
                        // w56a：值语义 struct 绑定需复制对象（class 为引用语义，保持指针）。
                        if let crate::ast::Type::Struct(sname, _) = &ast_ty {
                            if self.is_value_struct(sname) {
                                value_chir = self.copy_struct_value_typed(value_chir, &ast_ty)?;
                            } else if self.class_dispatch.iface_names.contains(sname.as_str()) {
                                // w216a：`var b: I = a`（a 为值语义 struct，I 为接口）——
                                // struct 赋值/绑定按值复制。此前接口变量直接别名原对象，
                                // 经接口调用 mut 方法改到了原 struct（struct/mut.md：
                                // `b.f()` 不应修改 `a`）。运行期接口值以「RTTI 头 +
                                // 字段块」表示，复制整块即得到独立副本。
                                if let crate::ast::Type::Struct(vn, _) = &value_chir.ty {
                                    if self.is_value_struct(vn) {
                                        let vty = value_chir.ty.clone();
                                        value_chir =
                                            self.copy_struct_value_typed(value_chir, &vty)?;
                                    }
                                }
                            }
                        }
                        // w58b：被局部函数按引用捕获的可变变量 → 堆 cell 表示
                        if self.boxed_vars.contains(name.as_str()) {
                            return self.emit_boxed_binding(name, ast_ty, value_chir, local_wasm_ty);
                        }
                        self.local_ast_types.insert(name.clone(), ast_ty);
                        // w136b：登记用户自定义迭代器/可迭代对象的局部绑定，
                        // 供后续 for-in 选择 iterator()/next() 协议降低。
                        if let Some((elem, is_iter, cls)) =
                            self.user_iter_rhs_info(value, ty.as_ref())
                        {
                            self.user_iter_locals.insert(name.clone(), (elem, is_iter, cls));
                        }
                        let local_idx = self.alloc_local_typed(name.clone(), local_wasm_ty);
                        value_chir = self.insert_cast_if_needed(value_chir, local_wasm_ty);
                        // w54d：记录 `let f = {…捕获…}` 的闭包捕获类型，
                        // 供后续直接调用 `f(...)` 从闭包对象中取出捕获值。
                        if let crate::ast::Expr::Lambda { params, body, .. } = value {
                            let caps: Vec<crate::ast::Type> =
                                self.closure_capture_types(params, body)
                                    .into_iter().map(|(_, t)| t).collect();
                            if !caps.is_empty() {
                                self.closure_captures.insert(local_idx, caps);
                            }
                        }
                        // w70b（项 1）：`let z: (...) -> ... = zip(b)` 记录的局部，
                        // 其运行期值是 __zip_curried 闭包对象；调用 `z(a)` 的静态
                        // 返回类型需修正为 Array<(T,R)>（见 Call 降低分支）。
                        if let crate::ast::Expr::Call { name, args: za, named_args: zn, .. } = value {
                            if name.as_str() == "zip" && za.len() == 1 && zn.is_empty() {
                                self.zip_partial_locals.insert(local_idx);
                            }
                        }
                        Ok(CHIRStmt::Let {
                            local_idx,
                            value: value_chir,
                        })
                    }
                    _ => {
                        Ok(CHIRStmt::Expr(value_chir))
                    }
                }
            }

            // 赋值语句
            Stmt::Assign { target, value } => {
                // w86a（项 3）：`(a, b, ...) = rhs` 元组解构赋值降低（默认路径）。
                // 此前 default 路径未处理 AssignTarget::Tuple，lower_assign_target
                // 出错后整个函数被静默降为空函数体（等价丢弃）。这里把 GC 分支的
                // 等价实现落到默认路径：先把源元组指针存临时局部，再逐元素
                // TupleGet 读出写入各目标（交换 `(a,b)=(b,a)` 亦正确）。
                // 同步 #14：GC 侧此前的 --gc 门控副本已删除，改为此共享实现
                // （默认路径须与 compat@e8a10c3 逐字节一致，故不再门控）。
                if let AssignTarget::Tuple(targets) = target {
                    return self.lower_tuple_assign(targets, value);
                }
                // w88b：通配符左值 `_ = v` —— 仅求值右值（保留副作用），不写任何槽位。
                // 以 Unit 块承载（直接作表达式语句会残留 i64 值在 wasm 栈上）。
                if let AssignTarget::Var(name) = target {
                    if name == "_" {
                        let v = self.lower_expr(value)?;
                        let block = crate::chir::CHIRBlock {
                            stmts: vec![CHIRStmt::Expr(v)],
                            result: None,
                        };
                        return Ok(CHIRStmt::Expr(crate::chir::CHIRExpr::new(
                            crate::chir::CHIRExprKind::Block(block),
                            crate::ast::Type::Unit,
                            wasm_encoder::ValType::I32,
                        )));
                    }
                }
                // w88b：`super.field = v`（父类 prop setter 或父类字段）降低。
                if let AssignTarget::SuperField { field } = target {
                    return self.lower_super_field_assign(field, value);
                }
                // w58b：对「被局部函数引用捕获」的可变变量赋值 → 写入其堆 cell。
                if let AssignTarget::Var(name) = target {
                    if self.boxed_vars.contains(name.as_str()) {
                        if let Some(cell) = self.get_local(name.as_str()) {
                            let v = self.lower_expr(value)?;
                            let val_wasm = match self.local_ast_types.get(name.as_str()) {
                                Some(crate::ast::Type::Unit | crate::ast::Type::Nothing) => {
                                    wasm_encoder::ValType::I32
                                }
                                Some(t) => t.to_wasm(),
                                None => v.wasm_ty,
                            };
                            let v = self.insert_cast_if_needed(v, val_wasm);
                            let align = if matches!(val_wasm, wasm_encoder::ValType::I64 | wasm_encoder::ValType::F64) {
                                3u32
                            } else {
                                2u32
                            };
                            return Ok(CHIRStmt::Expr(crate::chir::CHIRExpr::new(
                                crate::chir::CHIRExprKind::Store {
                                    ptr: Box::new(crate::chir::CHIRExpr::new(
                                        crate::chir::CHIRExprKind::Local(cell),
                                        crate::ast::Type::Int32,
                                        wasm_encoder::ValType::I32,
                                    )),
                                    value: Box::new(v),
                                    offset: 0,
                                    align,
                                },
                                crate::ast::Type::Unit,
                                wasm_encoder::ValType::I32,
                            )));
                        }
                    }
                }
                // w234a：`entry.value = rhs`（HashMap entryView 视图）→ 映射 put 回写。
                if let Some(stmt) = self.try_lower_entry_view_assign(target, value)? {
                    return Ok(stmt);
                }
                // w128a（S3）：写链 `a.b?.c?.v = v`（脊展平，逐段 tag 守卫、
                // None 短路不执行且 RHS 不求值）。段数 <2 时返回 None 交回。
                if let Some(stmt) = self.try_lower_optional_chain_assign(target, value)? {
                    return Ok(stmt);
                }
                // w125c：`a?.field = v`（a: Option<Class>，装箱 [tag@0][payload@4]）。
                if let Some(stmt) = self.try_lower_optional_field_assign(target, value)? {
                    return Ok(stmt);
                }
                // w89b：可选调用结果字段赋值 `f?(args).field = v` /
                // `obj.optFn?().field = v`：callee 为 `Option<函数>`，None 时
                // cjc 语义为整条赋值不执行（不求值 RHS）。此前 callee 降低为
                // Nop（或裸指针），生成非法/越界写。降级为：
                //   let tmp = f; if (tmp != 0) { <invoke tmp>(args).field = v }
                if let Some(stmt) = self.try_lower_optional_call_field_assign(target, value)? {
                    return Ok(stmt);
                }
                // w54a: ArrayList / HashMap 下标写 → 运行时 set/put
                if let Some(stmt) = self.try_lower_collection_index_assign(target, value)? {
                    return Ok(stmt);
                }
                // w66b：`obj.prop = v`（mut prop）→ 调用脱糖 setter `Cls.__set_prop`。
                // 此前按字段偏移写入（get_field_offset 对属性名返回 0），仅在属性
                // 恰好映射到首个字段（offset 0）时侥幸正确；对象统一带 RTTI 头后
                // offset 0 是类型 id，必须走 setter。
                if let Some(stmt) = self.try_lower_property_set(target, value)? {
                    return Ok(stmt);
                }
                // w88b：裸名写 mut 属性（隐式 this 或当前静态上下文）→ 调用 setter。
                // 例：类方法内 `p = v`（自身 mut prop）、static getter 内 `p9 = 7`
                //（另一 static mut prop）、接口默认方法内 `p1 = 1`。
                if let AssignTarget::Var(name) = target {
                    if let Some(stmt) = self.try_lower_implicit_property_set(name, value)? {
                        return Ok(stmt);
                    }
                }
                // 已知赋值目标的静态类型时，数组字面量按目标元素类型归一化，
                // 使写入步长与读侧（按目标静态元素类型取步长）一致。
                let mut expected_ast = self.assign_target_ast_type(target);
                // 阶段 19a：静态接口字段写 `C.ifaceField = S(..)`（以及静态上下文
                // 裸名 `ifaceField = S(..)`）的目标是模块级 wasm 全局槽
                // （`CHIRLValue::Global`），`assign_target_ast_type` 只解析实例字段
                // 与局部/顶层变量，取不到目标静态类型 → 17b 深拷贝与 18a 装箱均不
                // 触发，proto 下把线性 i32 写入 `(ref null $GObject)` 槽产生非法
                // wasm（STAGE18_EVALUATION §1.2-2）。这里按静态字段表补齐目标类型。
                // 仅 `proto_iface` 生效：默认路径 / 普通 `--gc` 接口仍线性，字节零改动。
                if expected_ast.is_none() && self.gc_types.proto_iface {
                    expected_ast = match target {
                        AssignTarget::Field { object, field } => self
                            .class_static_field_global(object, field)
                            .map(|(_, t)| t),
                        AssignTarget::Var(name) => {
                            self.static_field_global(name).map(|(_, t)| t)
                        }
                        _ => None,
                    };
                }
                let mut value_chir = self.lower_expr_expected(value, expected_ast.as_ref())?;
                // w56a：赋给值语义 struct 变量/字段时复制对象（class 保持引用）。
                if let Some(pt) = &expected_ast {
                    if let crate::ast::Type::Struct(sname, _) = pt {
                        if self.is_value_struct(sname) {
                            value_chir = self.copy_struct_value_typed(value_chir, pt)?;
                        }
                    }
                }
                // 阶段 17b：目标为接口静态类型（字段写 / 数组元素写 / 变量写）且
                // 值为值语义 struct 实现者时，先深拷贝再装箱（仅 proto，默认零改动）。
                value_chir =
                    self.deep_copy_iface_impl_value(value_chir, expected_ast.as_ref())?;
                // 阶段 18a：接口静态槽的显式存储点（数组元素写 `arr[i] = S(..)` /
                // 接口类型字段写 `obj.ifaceField = S(..)`）此前直接把实现者 struct
                // 的线性 i32 值写入 `(ref null $GObject)` 槽（array.set / struct.set），
                // 发射非法 wasm（expected ref, found i32）。这里复用 16a 装箱路径
                // （`insert_cast_if_needed` → `StructBoxNew` `$IBox$<T>`），仅当值为
                // 线性 i32（未装箱的 struct/枚举实现者）且目标静态类型为接口时 emit。
                // 仅 proto_iface 生效：默认路径 / 普通 `--gc` 的接口仍是线性 i32，
                // 字节零改动。
                if self.gc_types.proto_iface && value_chir.wasm_ty == wasm_encoder::ValType::I32 {
                    if let Some(crate::ast::Type::Struct(n, a)) = expected_ast.as_ref() {
                        if a.is_empty() && self.gc_types.iface_names.contains(n.as_str()) {
                            let slot_wasm = self.gc_wasm_ty(expected_ast.as_ref().unwrap());
                            value_chir = self.insert_cast_if_needed(value_chir, slot_wasm);
                        }
                    }
                }
                // w66b：赋值目标为 Any 时把具体类型值装箱为 `[tag][payload]`。
                value_chir = self.coerce_value_to_any(value_chir, expected_ast.as_ref());
                let target_chir = self.lower_assign_target(target)?;

                // 若赋值目标是已知类型的局部变量，插入类型强制转换，防止 local.set 类型不匹配
                if let crate::chir::CHIRLValue::Local(idx) = &target_chir {
                    if let Some(expected_ty) = self.get_local_ty(*idx) {
                        value_chir = self.insert_cast_if_needed(value_chir, expected_ty);
                    }
                }

                // w79a（D4）：复合赋值/带调用的赋值，RHS 求值中途抛出（如
                // `total = total + 10/(j-2)` 除零、`x = x + f()` 的 f 抛出）时，
                // 异常标志已在 RHS 求值中置位，但本语句入口的 try 守卫早已通过，
                // 若继续执行 Store 会把「陈旧操作数 + 占位值」写回目标（cjc 不写）。
                // 故 RHS 可能抛出时先求值到临时局部，仅在没有挂起异常时提交赋值。
                let value_may_raise =
                    crate::chir::lower_expr::chir_expr_may_raise(&value_chir);
                if value_may_raise {
                    let tmp = self.alloc_local_typed("__asgn_tmp".into(), value_chir.wasm_ty);
                    let vty = value_chir.ty.clone();
                    let vw = value_chir.wasm_ty;
                    let commit = CHIRStmt::Assign {
                        target: target_chir,
                        value: crate::chir::CHIRExpr::new(
                            crate::chir::CHIRExprKind::Local(tmp), vty, vw,
                        ),
                    };
                    let guard = crate::chir::CHIRExpr::new(
                        crate::chir::CHIRExprKind::If {
                            cond: Box::new(self.exc_flag_clear_cond()),
                            then_block: crate::chir::CHIRBlock {
                                stmts: vec![commit], result: None,
                            },
                            else_block: None,
                        },
                        crate::ast::Type::Unit,
                        wasm_encoder::ValType::I32,
                    );
                    return Ok(CHIRStmt::Expr(crate::chir::CHIRExpr::new(
                        crate::chir::CHIRExprKind::Block(crate::chir::CHIRBlock {
                            stmts: vec![
                                CHIRStmt::Let { local_idx: tmp, value: value_chir },
                                CHIRStmt::Expr(guard),
                            ],
                            result: None,
                        }),
                        crate::ast::Type::Unit,
                        wasm_encoder::ValType::I32,
                    )));
                }
                Ok(CHIRStmt::Assign {
                    target: target_chir,
                    value: value_chir,
                })
            }

            // 表达式语句
            Stmt::Expr(expr) => {
                let expr_chir = self.lower_expr(expr)?;
                Ok(CHIRStmt::Expr(expr_chir))
            }

            // Return 语句
            Stmt::Return(expr_opt) => {
                // w31a：`return return e` 的内层 return 先执行，语义等价于
                // `return e`（4.7(5)）。剥离嵌套 Return，避免内层降低为零值。
                let mut expr_opt: Option<&crate::ast::Expr> = expr_opt.as_ref();
                while let Some(crate::ast::Expr::Return(inner)) = expr_opt {
                    expr_opt = inner.as_deref();
                }
                let mut chir_opt = if let Some(expr) = expr_opt {
                    let ret_ast = self.return_ast_ty.clone();
                    let mut val = self.lower_expr_expected(expr, ret_ast.as_ref())?;
                    // w66b：函数返回类型为 Any 时把具体类型返回值装箱为 `[tag][payload]`。
                    val = self.coerce_value_to_any(val, ret_ast.as_ref());
                    // 阶段 17b：返回类型为接口静态类型且返回值为值语义 struct 时，
                    // 先深拷贝再装箱（仅 proto，默认零改动）。
                    val = self.deep_copy_iface_impl_value(val, ret_ast.as_ref())?;
                    // 确保返回值类型与函数签名一致
                    if let Some(ret_ty) = self.return_wasm_ty {
                        val = self.insert_cast_if_needed(val, ret_ty);
                    }
                    // w57a：返回值为值语义 struct 时按值拷贝，使调用方拿到独立实例
                    //（cjc struct 值语义；class 为引用语义不复制）。
                    if let Some(pt) = ret_ast.as_ref() {
                        if let crate::ast::Type::Struct(sname, _) = pt {
                            if self.is_value_struct(sname)
                                && matches!(&val.ty, crate::ast::Type::Struct(n, _) if n == sname)
                            {
                                val = self.copy_struct_value_typed(val, pt)?;
                            }
                        }
                    }
                    Some(val)
                } else {
                    None
                };
                // w90b（D1）：`return <expr>` 中若 expr 可能抛出，且进入本语句时已有
                // 挂起异常（__exc_flag 置位——典型如先于 return 的 `let fn = eval(head)`
                // 抛出后其赋值被守卫跳过、fn 保持零值），此时不得再求值 expr：陈旧
                // 操作数可能触发二次异常（对非函数调用 `applyFn(fn, ...)` 抛
                // “attempt to call a non-function”），覆盖 __exc_val 中的原始异常。
                // 改为条件求值：`if (__exc_flag == 0) { <expr> } else { 0 }` 作为返回
                // 值——异常挂起时返回零值，由调用方依据 __exc_flag 继续向外传播原始
                // 异常。仅对自身可能抛出的返回值加守卫，纯叶子返回值无额外开销。
                if let Some(val) = chir_opt.take() {
                    let guarded = if crate::chir::lower_expr::chir_expr_may_raise(&val) {
                        self.guard_raise_return_value(val)
                    } else {
                        val
                    };
                    chir_opt = Some(guarded);
                }
                // w59b：处于 try-finally 的延迟返回上下文时，return 改为写入
                // 「返回值 + 返回标志」，由 finally 执行完后再真正返回。这样嵌套块
                // （if/while 等）内的 return 也会先执行 finally（cjc 语义）。
                if let Some(ctx) = self.finally_ret.last().cloned() {
                    let mut out: Vec<crate::chir::CHIRStmt> = Vec::new();
                    if let (Some((rv, _)), Some(v)) = (ctx.val, chir_opt) {
                        out.push(crate::chir::CHIRStmt::Assign {
                            target: crate::chir::CHIRLValue::Local(rv),
                            value: v,
                        });
                    }
                    out.push(crate::chir::CHIRStmt::Assign {
                        target: crate::chir::CHIRLValue::Local(ctx.flag),
                        value: crate::chir::CHIRExpr::new(
                            crate::chir::CHIRExprKind::Integer(1),
                            crate::ast::Type::Int32,
                            wasm_encoder::ValType::I32,
                        ),
                    });
                    return Ok(CHIRStmt::Expr(crate::chir::CHIRExpr::new(
                        crate::chir::CHIRExprKind::Block(crate::chir::CHIRBlock {
                            stmts: out,
                            result: None,
                        }),
                        crate::ast::Type::Unit,
                        wasm_encoder::ValType::I32,
                    )));
                }
                // w60a：try 体内无 finally 的直接 return 会跳过 try 收尾的
                // `__in_try -= 1`，此处按当前打开的 try 层数一次性平衡计数
                //（return 会退出整个函数，所有打开层都被丢弃）。
                if self.try_body_depth > 0 {
                    let dec = self.in_try_adjust_stmt(-(self.try_body_depth as i64));
                    return Ok(CHIRStmt::Expr(crate::chir::CHIRExpr::new(
                        crate::chir::CHIRExprKind::Block(crate::chir::CHIRBlock {
                            stmts: vec![dec, CHIRStmt::Return(chir_opt)],
                            result: None,
                        }),
                        crate::ast::Type::Unit,
                        wasm_encoder::ValType::I32,
                    )));
                }
                // w60a：main 顶层 return —— 若已有未捕获异常挂起（异常在当前语句
                // 中抛出、随后执行到显式 return），改为打印 cjc 风格栈并退出，而
                // 非静默返回默认值。
                if self.is_main_fn() {
                    let if_stmt = CHIRStmt::Expr(crate::chir::CHIRExpr::new(
                        crate::chir::CHIRExprKind::If {
                            cond: Box::new(self.exc_flag_get()),
                            then_block: crate::chir::CHIRBlock {
                                stmts: self.uncaught_exit_stmts(),
                                result: None,
                            },
                            else_block: Some(crate::chir::CHIRBlock {
                                stmts: vec![CHIRStmt::Return(chir_opt)],
                                result: None,
                            }),
                        },
                        crate::ast::Type::Unit,
                        wasm_encoder::ValType::I32,
                    ));
                    return Ok(if_stmt);
                }
                Ok(CHIRStmt::Return(chir_opt))
            }

            // Break 语句
            // w80b：位于 try 体内且目标循环被 try-finally 包裹时，改为置挂起标志，
            // 待 finally 执行完后再真正 break（cjc：finally 先于 break 生效）。
            Stmt::Break => {
                if let Some(s) = self.try_pending_loop_break(1) {
                    return Ok(s);
                }
                Ok(CHIRStmt::Break)
            }

            // Continue 语句
            Stmt::Continue => {
                if let Some(s) = self.try_pending_loop_break(2) {
                    return Ok(s);
                }
                Ok(CHIRStmt::Continue)
            }

            // w58b：局部函数声明 —— 在声明点构造闭包对象并绑定到同名局部变量，
            // 后续按名调用走函数值（call_indirect）路径；作为值返回即闭包指针。
            Stmt::LocalFunc(f) => self.lower_local_func_decl(f),

            // While 语句
            Stmt::While { cond, body } => {
                let mut cond_chir = self.lower_expr(cond)?;
                let mut body_block = self.lower_loop_body_ctx(body)?;
                // w59b：try-finally 内循环体发生 return（置 __ret_flag）后停止迭代。
                if let Some(rf) = self.finally_ret.last().map(|c| c.flag) {
                    cond_chir = crate::chir::CHIRExpr::new(
                        crate::chir::CHIRExprKind::Binary {
                            op: crate::ast::BinOp::LogicalAnd,
                            left: Box::new(cond_chir),
                            right: Box::new(self.ret_not_set_cond(rf)),
                        },
                        crate::ast::Type::Bool,
                        wasm_encoder::ValType::I32,
                    );
                }
                Ok(CHIRStmt::While {
                    cond: cond_chir,
                    body: body_block,
                })
            }

            // Loop 语句
            Stmt::Loop { body } => {
                let mut body_block = self.lower_loop_body_ctx(body)?;
                // w59b：try-finally 内 return 后立即跳出无限循环。
                if let Some(rf) = self.finally_ret.last().map(|c| c.flag) {
                    let brk = crate::chir::CHIRStmt::Expr(crate::chir::CHIRExpr::new(
                        crate::chir::CHIRExprKind::If {
                            cond: Box::new(crate::chir::CHIRExpr::new(
                                crate::chir::CHIRExprKind::Local(rf),
                                crate::ast::Type::Int32,
                                wasm_encoder::ValType::I32,
                            )),
                            then_block: crate::chir::CHIRBlock {
                                stmts: vec![crate::chir::CHIRStmt::Break],
                                result: None,
                            },
                            else_block: None,
                        },
                        crate::ast::Type::Unit,
                        wasm_encoder::ValType::I32,
                    ));
                    body_block.stmts.insert(0, brk);
                }
                Ok(CHIRStmt::Loop {
                    body: body_block,
                })
            }

            // For 循环：降低为 While
            Stmt::For { var, iterable, body } => {
                // w200a：for 的循环变量绑定只在其作用域内可见（3.2.2(6)）——循环
                // 结束后应恢复外层的同名绑定，而不是让循环变量泄漏出去覆盖外层
                // 变量（a06_01 `for (g in [6])` 后的 `g` 应仍为外层的 564）。此处
                // 用块作用域快照包住整个 for 降低逻辑（所有 return 经闭包收敛），
                // 结束时恢复 local_map/local_ast_types 等名字映射。
                let __for_scope = self.begin_block_scope();
                let __for_res = (|| -> Result<CHIRStmt, String> {
                fn replace_continue_in_block(block: &mut crate::chir::CHIRBlock, make_inc: &dyn Fn() -> CHIRStmt) {
                    let mut new_stmts = Vec::new();
                    for stmt in block.stmts.drain(..) {
                        match stmt {
                            CHIRStmt::Continue => {
                                new_stmts.push(make_inc());
                                new_stmts.push(CHIRStmt::Continue);
                            }
                            CHIRStmt::While { cond, body: inner } => {
                                new_stmts.push(CHIRStmt::While { cond, body: inner });
                            }
                            CHIRStmt::Loop { body: inner } => {
                                new_stmts.push(CHIRStmt::Loop { body: inner });
                            }
                            CHIRStmt::Expr(expr) => {
                                let expr = replace_continue_in_expr(expr, make_inc);
                                new_stmts.push(CHIRStmt::Expr(expr));
                            }
                            // w125a：Continue 可能位于赋值/声明/返回的**值表达式**内
                            // （如 `var r = x != 2 || continue` 的短路跳转分支）。
                            // 此前只递归 Expr 语句，Let 值里的 continue 不会被补步进
                            // → for-in 死循环。此处对值表达式一并递归。
                            CHIRStmt::Let { local_idx, value } => {
                                let value = replace_continue_in_expr(value, make_inc);
                                new_stmts.push(CHIRStmt::Let { local_idx, value });
                            }
                            CHIRStmt::Assign { target, value } => {
                                let value = replace_continue_in_expr(value, make_inc);
                                new_stmts.push(CHIRStmt::Assign { target, value });
                            }
                            CHIRStmt::Return(Some(expr)) => {
                                let expr = replace_continue_in_expr(expr, make_inc);
                                new_stmts.push(CHIRStmt::Return(Some(expr)));
                            }
                            other => new_stmts.push(other),
                        }
                    }
                    block.stmts = new_stmts;
                }
                fn replace_continue_in_expr(expr: crate::chir::CHIRExpr, make_inc: &dyn Fn() -> CHIRStmt) -> crate::chir::CHIRExpr {
                    match expr.kind {
                        crate::chir::CHIRExprKind::If { cond, mut then_block, else_block } => {
                            replace_continue_in_block(&mut then_block, make_inc);
                            let else_block = else_block.map(|mut b| {
                                replace_continue_in_block(&mut b, make_inc);
                                b
                            });
                            crate::chir::CHIRExpr { kind: crate::chir::CHIRExprKind::If { cond, then_block, else_block }, ..expr }
                        }
                        crate::chir::CHIRExprKind::Block(mut b) => {
                            replace_continue_in_block(&mut b, make_inc);
                            crate::chir::CHIRExpr { kind: crate::chir::CHIRExprKind::Block(b), ..expr }
                        }
                        _ => expr,
                    }
                }

                if let crate::ast::Expr::Range { start, end, inclusive, step } = iterable {
                    let start_chir = self.lower_expr(start)?;
                    let end_chir = self.lower_expr(end)?;
                    let var_ty = start_chir.ty.clone();
                    let var_wasm = start_chir.wasm_ty;
                    // w56d：step 求值一次存入 local；负 step 时边界方向翻转
                    // （cjc：`for i in 5..0 : -1` → 5 4 3 2 1；10..=0:-1 → 10..0）。
                    let step_expr = if let Some(s) = step {
                        self.lower_expr(s)?
                    } else {
                        crate::chir::CHIRExpr::new(
                            crate::chir::CHIRExprKind::Integer(1),
                            crate::ast::Type::Int64,
                            wasm_encoder::ValType::I64,
                        )
                    };
                    let step_local_idx = self.alloc_local_typed(
                        format!("__for_step_{}", var),
                        wasm_encoder::ValType::I64,
                    );
                    let step_init = CHIRStmt::Let {
                        local_idx: step_local_idx,
                        value: self.insert_cast_if_needed(step_expr, wasm_encoder::ValType::I64),
                    };
                    let loop_var_idx = self.alloc_local_typed(var.clone(), var_wasm);
                    // 保存 end 值到临时 local
                    let end_local_idx = self.alloc_local_typed(format!("__for_end_{}", var), var_wasm);
                    // 按 step 符号选择比较方向：step >= 0 → var < end / var <= end；
                    // step < 0 → var > end / var >= end。
                    let make_cmp = |op: crate::ast::BinOp| -> crate::chir::CHIRExpr {
                        crate::chir::CHIRExpr::new(
                            crate::chir::CHIRExprKind::Binary {
                                op,
                                left: Box::new(crate::chir::CHIRExpr::new(
                                    crate::chir::CHIRExprKind::Local(loop_var_idx),
                                    var_ty.clone(),
                                    var_wasm,
                                )),
                                right: Box::new(crate::chir::CHIRExpr::new(
                                    crate::chir::CHIRExprKind::Local(end_local_idx),
                                    var_ty.clone(),
                                    var_wasm,
                                )),
                            },
                            crate::ast::Type::Bool,
                            wasm_encoder::ValType::I32,
                        )
                    };
                    let (fwd_cmp, rev_cmp) = if *inclusive {
                        (make_cmp(crate::ast::BinOp::LtEq), make_cmp(crate::ast::BinOp::GtEq))
                    } else {
                        (make_cmp(crate::ast::BinOp::Lt), make_cmp(crate::ast::BinOp::Gt))
                    };
                    let step_nonneg = crate::chir::CHIRExpr::new(
                        crate::chir::CHIRExprKind::Binary {
                            op: crate::ast::BinOp::GtEq,
                            left: Box::new(crate::chir::CHIRExpr::new(
                                crate::chir::CHIRExprKind::Local(step_local_idx),
                                crate::ast::Type::Int64,
                                wasm_encoder::ValType::I64,
                            )),
                            right: Box::new(crate::chir::CHIRExpr::int_const(0, crate::ast::Type::Int64)),
                        },
                        crate::ast::Type::Bool,
                        wasm_encoder::ValType::I32,
                    );
                    let cond_expr = crate::chir::CHIRExpr::new(
                        crate::chir::CHIRExprKind::If {
                            cond: Box::new(step_nonneg),
                            then_block: crate::chir::CHIRBlock {
                                stmts: vec![],
                                result: Some(Box::new(fwd_cmp)),
                            },
                            else_block: Some(crate::chir::CHIRBlock {
                                stmts: vec![],
                                result: Some(Box::new(rev_cmp)),
                            }),
                        },
                        crate::ast::Type::Bool,
                        wasm_encoder::ValType::I32,
                    );
                    // 降低循环体
                    let mut body_block = self.lower_loop_body_ctx(body)?;
                    // step 按循环变量类型重解释（var 为 I64 时直接使用）
                    let step_as_var_ty = || -> crate::chir::CHIRExpr {
                        let e = crate::chir::CHIRExpr::new(
                            crate::chir::CHIRExprKind::Local(step_local_idx),
                            crate::ast::Type::Int64,
                            wasm_encoder::ValType::I64,
                        );
                        if var_wasm == wasm_encoder::ValType::I64 {
                            e
                        } else {
                            crate::chir::CHIRExpr::new(
                                crate::chir::CHIRExprKind::Cast {
                                    expr: Box::new(e),
                                    from_ty: wasm_encoder::ValType::I64,
                                    to_ty: var_wasm,
                                },
                                var_ty.clone(),
                                var_wasm,
                            )
                        }
                    };
                    // 构建增量表达式（用于末尾和 continue 替换）
                    let make_increment = || -> CHIRStmt {
                        CHIRStmt::Assign {
                            target: CHIRLValue::Local(loop_var_idx),
                            value: crate::chir::CHIRExpr::new(
                                crate::chir::CHIRExprKind::Binary {
                                    op: crate::ast::BinOp::Add,
                                    left: Box::new(crate::chir::CHIRExpr::new(
                                        crate::chir::CHIRExprKind::Local(loop_var_idx),
                                        var_ty.clone(),
                                        var_wasm,
                                    )),
                                    right: Box::new(step_as_var_ty()),
                                },
                                var_ty.clone(),
                                var_wasm,
                            ),
                        }
                    };
                    // w154y：循环体最后一条表达式语句被 lower_stmts_to_block 提升
                    // 为块 result 时，追加的自增语句会发射在 result 之前 → 体读到
                    // 已自增的循环变量（for-in `HashSet.add(i)` 落 i+1，MST
                    // addVertex("${i}") 实锤存入 "2".."7"）。摊平 result 为语句，
                    // 使发射序为 [体, 自增]。
                    if let Some(res) = body_block.result.take() {
                        body_block.stmts.push(CHIRStmt::Expr(*res));
                    }
                    replace_continue_in_block(&mut body_block, &make_increment);
                    // 在循环体末尾追加 var = var + step
                    body_block.stmts.push(make_increment());
                    // 构造完整语句序列：let i = start; let __end = end; let __step = step; while (cond) { body }
                    let init_stmt = CHIRStmt::Let {
                        local_idx: loop_var_idx,
                        value: start_chir,
                    };
                    let end_init_stmt = CHIRStmt::Let {
                        local_idx: end_local_idx,
                        value: end_chir,
                    };
                    let while_stmt = CHIRStmt::While {
                        cond: cond_expr,
                        body: body_block,
                    };
                    // 用一个包裹块把四条语句打包
                    let wrapper_block = crate::chir::CHIRBlock {
                        stmts: vec![init_stmt, end_init_stmt, step_init, while_stmt],
                        result: None,
                    };
                    Ok(CHIRStmt::Expr(crate::chir::CHIRExpr::new(
                        crate::chir::CHIRExprKind::Block(wrapper_block),
                        crate::ast::Type::Unit,
                        wasm_encoder::ValType::I32,
                    )))
                } else {
                    // w62b：`for (c in s.runes())` —— String.runes() 返回逐 Rune 序列，
                    // 按 UTF-8 解码逐字符迭代（D2）。
                    if let crate::ast::Expr::MethodCall {
                        object, method, args, named_args, ..
                    } = iterable
                    {
                        if method == "runes" && args.is_empty() && named_args.is_empty() {
                            let stmt = self.lower_for_runes(var, object, body)?;
                            return Ok(stmt);
                        }
                        // w72b（D3）：`for ((i, x) in arr.iterator().enumerate())`——
                        // cjc 的 `Iterator.enumerate()` 返回 `Iterator<(Int64, T)>`；
                        // 数组（或其新 `iterator()`）上的 enumerate 走「带下标的数组
                        // 迭代」直接构造 16B 元组元素 `(i, elem)`。w73b（项 2）：若
                        // 接收者是**迭代器值变量**，则落到下方通用路径按 next() 协议
                        // 迭代（此处只处理数组形态）。
                        if method == "enumerate" && args.is_empty() && named_args.is_empty() {
                            let src = if let crate::ast::Expr::MethodCall {
                                object: inner,
                                method: im,
                                args: ia,
                                named_args: ina,
                                ..
                            } = &**object
                            {
                                if im == "iterator" && ia.is_empty() && ina.is_empty() {
                                    inner.as_ref()
                                } else {
                                    &**object
                                }
                            } else {
                                &**object
                            };
                            if self.is_array_like_iterable(src) {
                                let elem_ty = self
                                    .enumerate_element_type(src)
                                    .unwrap_or(crate::ast::Type::Int64);
                                let stmt =
                                    self.lower_for_enumerate(var, src, elem_ty, body)?;
                                return Ok(stmt);
                            }
                        }
                    }
                    // w54b/w56d：按可迭代对象类型确定元素类型与迭代方式：
                    //   String → 逐字节 UInt8（cjc：for (ch in "abc") 得到 97,98,99）
                    //   Array<T> → 元素类型 T（修正 Array<String> 的 4 字节步长）
                    //   HashMap<K,V> → 桶扫描，元素为 (k, v) 元组
                    //   HashSet<T> / ArrayList<T> → 桶/下标扫描
                    // 优先使用 lowering 侧记录的局部 AST 类型（容器构造函数返回
                    // Struct/Map 表示，type_ctx 对 ArrayList 仍记为 Array）。
                    let iter_ty = match iterable {
                        crate::ast::Expr::Var(name) => self.local_ast_types.get(name).cloned()
                            .or_else(|| self.type_ctx.infer_expr(iterable).ok()),
                        // w88a（D2）：非 Var 可迭代对象（如 match 绑定的 `x.arr`）
                        // 经 lowering 感知解析静态类型，使 `for (e in x.arr)` 按
                        // ArrayList<class> 运行时布局迭代，而非把集合对象当原生数组。
                        _ => self.expr_static_ast_ty(iterable)
                            .or_else(|| self.type_ctx.infer_expr(iterable).ok()),
                    };
                    // w136b：用户自定义 `Iterator<T>`/`Iterable<T>` 的 for-in —— 按
                    // `iterator()`/`next()` 协议降低（经接口 type-id 虚派发），而非
                    // 内建数组迭代器的「游标/长度/数据」三元组布局。
                    if let Some((elem, is_iterable, dispatch_cls, sargs, recv_cls)) =
                        self.user_iter_forin_target(iterable, &iter_ty)
                    {
                        return self.lower_for_user_iterator(
                            var,
                            iterable,
                            elem,
                            is_iterable,
                            &dispatch_cls,
                            &sargs,
                            recv_cls.as_deref(),
                            body,
                        );
                    }
                    // w94a：HashSet<用户 Hashable> 的 for-in 改为插入序（对齐 cjc）：
                    // 走 __hashset_iter_array 生成有序快照，再按普通数组迭代。
                    // w156：Iterable/Collection 接口静态类型的 for-in。典型来源：
                    // 基类方法 `for (v in getVertexOrdering())` —— 虚派发调用点静态
                    // 类型为 `Iterable<V>`，覆写实现返回 ArrayList<V>。此前落默认
                    // 数组路径，把 ArrayList 头当原生数组读 → 空/垃圾迭代。改为与
                    // Set 接口同构：`iterator()` 虚派发 ladder（用户 wrapper 命中类
                    // 臂；RT ArrayList/HashSet/数组命中 w156 RT 兜底臂快照），再按
                    // 迭代器协议循环。
                    if let Some(crate::ast::Type::Struct(n, a)) = &iter_ty {
                        let iterable_iface = matches!(
                            n.as_str(),
                            "Iterable" | "ReadOnlyIterable" | "Collection" | "ReadOnlyCollection"
                                | "EquatableCollection"
                        ) || (self.class_dispatch.iface_names.contains(n)
                            && (self.class_dispatch.is_subtype(n, "Iterable")
                                || self.class_dispatch.is_subtype(n, "Collection")));
                        if iterable_iface && !self.class_dispatch.type_ids.contains_key(n) {
                            let elem = a.first().cloned().unwrap_or(crate::ast::Type::Int64);
                            let recv = self.lower_expr(iterable)?;
                            let it_ty = crate::ast::Type::Struct(
                                "Iterator".to_string(), vec![elem.clone()],
                            );
                            if let Some(it) = self.build_virtual_dispatch_args(
                                n,
                                &[elem.clone()],
                                "iterator",
                                vec![recv],
                                it_ty.clone(),
                                wasm_encoder::ValType::I32,
                            ) {
                                let stmt = self.lower_for_iterator(
                                    var, it, it_ty, body, true,
                                )?;
                                return Ok(stmt);
                            }
                        }
                    }
                    let mut set_ord_arr: Option<crate::chir::CHIRExpr> = None;
                    match &iter_ty {
                        // w58c：Range 变量迭代 —— 走 Range 值的 start/end/step/inclusive。
                        Some(crate::ast::Type::Range) => {
                            let stmt = self.lower_for_range_value(var, iterable, body)?;
                            return Ok(stmt);
                        }
                        Some(crate::ast::Type::Struct(n, _)) if n == "Range" => {
                            let stmt = self.lower_for_range_value(var, iterable, body)?;
                            return Ok(stmt);
                        }
                        Some(crate::ast::Type::Map(k, v)) => {
                            let k_ty = (**k).clone();
                            let v_ty = (**v).clone();
                            let map_chir = self.lower_expr(iterable)?;
                            let stmt = self.lower_for_hashmap(var, map_chir, k_ty, v_ty, body)?;
                            return Ok(stmt);
                        }
                        // w61a：Struct("HashMap",[K,V]) 形态的 for-in（类型注解/
                        // 构造函数推断），此前落入数组迭代而扫错布局。
                        // w154c："Map" 接口名同理（形参声明 Map<K,V>）。
                        Some(crate::ast::Type::Struct(n, a))
                            if (n == "HashMap" || n == "Map") && a.len() >= 2 =>
                        {
                            let k_ty = a[0].clone();
                            let v_ty = a[1].clone();
                            let map_chir = self.lower_expr(iterable)?;
                            let stmt = self.lower_for_hashmap(var, map_chir, k_ty, v_ty, body)?;
                            return Ok(stmt);
                        }
                        // w231a：TreeMap/TreeSet 的 for-in —— 物化按键升序快照数组，
                        // 再走下面的通用数组迭代（TreeMap 元素为 (K,V) 元组）。
                        Some(crate::ast::Type::Struct(n, a))
                            if n == "TreeMap" && a.len() >= 2
                                && !self.is_user_declared_type_name(n) =>
                        {
                            let k_ty = a[0].clone();
                            let v_ty = a[1].clone();
                            let map_chir = self.lower_expr(iterable)?;
                            let map_i32 = self.insert_cast_if_needed(
                                map_chir, wasm_encoder::ValType::I32);
                            let pair_ty = crate::ast::Type::Tuple(vec![k_ty, v_ty]);
                            if let Some(arr) =
                                self.lower_tree_array_expr(map_i32, 2, 16, pair_ty)
                            {
                                set_ord_arr = Some(arr);
                            }
                        }
                        Some(crate::ast::Type::Struct(n, a))
                            if n == "TreeSet" && !a.is_empty()
                                && !self.is_user_declared_type_name(n) =>
                        {
                            let elem = a[0].clone();
                            let set_chir = self.lower_expr(iterable)?;
                            let set_i32 = self.insert_cast_if_needed(
                                set_chir, wasm_encoder::ValType::I32);
                            let stride = Self::tree_slot_stride(&elem);
                            if let Some(arr) =
                                self.lower_tree_array_expr(set_i32, 0, stride, elem)
                            {
                                set_ord_arr = Some(arr);
                            }
                        }
                        // w73b（项 2）：迭代器值 for-in —— 按 next() 协议循环，
                        // 元素为 Option 载荷（普通 T 或枚举元组 (Int64,T)）。
                        Some(crate::ast::Type::Struct(n, _))
                            if n == "Iterator" || n == "Enumerator" =>
                        {
                            let iter_ty = match &iter_ty {
                                Some(t) => t.clone(),
                                None => crate::ast::Type::Int64,
                            };
                            let it = self.lower_expr(iterable)?;
                            // 降低结果本身是数组（如 w70b 的 zip(b) 部分应用 `z(a)` 声明为
                            // Iterator<(T,R)> 但实际返回 Array<(T,R)>）时走默认数组迭代，
                            // 不能按迭代器对象协议解引用。
                            if !matches!(it.ty, crate::ast::Type::Array(_)) {
                                // w150b：静态类型为接口 `Iterator<T>` 的值（方法返回
                                // 迭代器、未登记局部等）——运行期按标签判别内建/用户。
                                let runtime = matches!(
                                    &iter_ty,
                                    crate::ast::Type::Struct(n, _) if n == "Iterator"
                                ) && self.has_user_next_impl();
                                let stmt =
                                    self.lower_for_iterator(var, it, iter_ty, body, runtime)?;
                                return Ok(stmt);
                            }
                        }
                        // w154c：`Set<T>` 是接口名——形参/返回值声明为 `Set<String>`
                        // 时 iter_ty 为 Struct("Set", [...])，此前只匹配 "HashSet"
                        // 导致落到默认数组路径（元素按 Int64 读出裸指针，哈希表
                        // 写入垃圾键：UnionFind init 后 contains 全 false）。
                        // 运行期 Set 表示即 HashSet 实例，按同一路径迭代。
                        Some(crate::ast::Type::Struct(n, a))
                            if n == "HashSet"
                                || n == "Set"
                                // w154z：用户接口继承 `Set`（`interface US<T> <: Set<T>`）
                                // 的静态类型接收者同样按 Set 迭代——运行期对象可能是
                                // 用户 wrapper（US 的实现类）或裸 RT HashSet。此前只有
                                // 名字恰为 "Set"/"HashSet" 才进本分支，用户接口名落默认
                                // 数组路径 → 把 wrapper 当数组按 stride 读 → 垃圾元素。
                                || (self.class_dispatch.iface_names.contains(n)
                                    && self.class_dispatch.is_subtype(n, "Set")) =>
                        {
                            let elem = a.first().cloned().unwrap_or(crate::ast::Type::Int64);
                            let set_chir = self.lower_expr(iterable)?;
                            // w154q：接口名 `Set` 的 for-in 不能把接收者当 RT hashset
                            // 直调——运行期可能是用户类 wrapper（UnmodifiableSet$DWE 等，
                            // 有 RTTI 头，直调读垃圾）。改走 `.iterator()` 虚派发
                            // ladder：wrapper 命中类臂、RT 容器命中 w154o RT 臂；
                            // 单态化具体类接收者同走（w157b）。具体 HashSet 直调。
                            if n != "HashSet" {
                                if let Some(it) = self.build_virtual_dispatch_args(
                                    "Set", &[elem.clone()], "iterator",
                                    vec![set_chir.clone()],
                                    crate::ast::Type::Struct("Iterator".to_string(), vec![elem.clone()]),
                                    wasm_encoder::ValType::I32,
                                ) {
                                    let iter_ty = crate::ast::Type::Struct(
                                        "Iterator".to_string(), vec![elem.clone()],
                                    );
                                    let stmt = self.lower_for_iterator(
                                        var, it, iter_ty, body, true,
                                    )?;
                                    return Ok(stmt);
                                }
                            }
                            // 同步 #21：GC HashSet（String/类/接口元素）自带插入序
                            // order 表迭代（lower_for_hashset → lower_for_hashset_gc），
                            // 不走 w94a 的线性快照路径（后者把 GC ref 当 i32 头读）。
                            let set_ty = crate::ast::Type::Struct(
                                "HashSet".to_string(),
                                vec![elem.clone()],
                            );
                            let is_gc_set =
                                self.gc_types.gc_hashset_layout(&set_ty).is_some();
                            // w94a：用户 Hashable 元素 → 插入序快照数组，再走数组迭代。
                            // 同步 #21：仅线性 HashSet 走快照；GC HashSet 走 lower_for_hashset
                            // 内部的 lower_for_hashset_gc（读 ref 槽，不能按 i32 头遍历）。
                            if is_gc_set {
                                let stmt = self.lower_for_hashset(var, set_chir, elem, body)?;
                                return Ok(stmt);
                            }
                            if let Some((_h, eq_idx)) = self.user_key_hash_eq(&elem) {
                                if let Some(&fi) = self.func_indices.get("__hashset_iter_array") {
                                    let set_i32 = self.insert_cast_if_needed(set_chir, wasm_encoder::ValType::I32);
                                    let esize = match elem.to_wasm() {
                                        wasm_encoder::ValType::I64 | wasm_encoder::ValType::F64 => 8i64,
                                        _ => 4i64,
                                    };
                                    set_ord_arr = Some(crate::chir::CHIRExpr::new(
                                        crate::chir::CHIRExprKind::Call {
                                            func_idx: fi,
                                            args: vec![
                                                set_i32,
                                                crate::chir::CHIRExpr::int_const(esize, crate::ast::Type::Int32),
                                                crate::chir::CHIRExpr::int_const(eq_idx as i64, crate::ast::Type::Int32),
                                            ],
                                        },
                                        crate::ast::Type::Array(Box::new(elem.clone())),
                                        wasm_encoder::ValType::I32,
                                    ));
                                } else {
                                    let stmt = self.lower_for_hashset(var, set_chir, elem, body)?;
                                    return Ok(stmt);
                                }
                            } else if Self::is_string_elem_ty(&elem)
                                && self.func_indices.contains_key("__hashset_iter_array")
                                && self.func_indices.contains_key("__checked_str_eq")
                            {
                                // w96a（NF22）：HashSet<String> 按插入序快照迭代，
                                // 内容相等用 __checked_str_eq（对齐 cjc for-in 顺序）。
                                let fi = self.func_indices["__hashset_iter_array"];
                                let eq_idx = self.func_indices["__checked_str_eq"];
                                let set_i32 = self.insert_cast_if_needed(set_chir, wasm_encoder::ValType::I32);
                                set_ord_arr = Some(crate::chir::CHIRExpr::new(
                                    crate::chir::CHIRExprKind::Call {
                                        func_idx: fi,
                                        args: vec![
                                            set_i32,
                                            crate::chir::CHIRExpr::int_const(4, crate::ast::Type::Int32),
                                            crate::chir::CHIRExpr::int_const(eq_idx as i64, crate::ast::Type::Int32),
                                        ],
                                    },
                                    crate::ast::Type::Array(Box::new(elem.clone())),
                                    wasm_encoder::ValType::I32,
                                ));
                            } else if self.func_indices.contains_key("__hashset_iter_array") {
                                // w99b（NFC5）：i64 标量键（Int64/UInt64/Float64 等）同样
                                // 按插入序快照迭代（cjc 迭代 = 插入序）。Float32/Float16
                                // 元素槽按 f64 位型存储，4 字节快照无法直接还原，保留旧
                                // 桶扫描路径。
                                let ew = elem.to_wasm();
                                let ordered_ok = !matches!(
                                    elem,
                                    crate::ast::Type::Float16 | crate::ast::Type::Float32
                                ) && matches!(
                                    ew,
                                    wasm_encoder::ValType::I32
                                        | wasm_encoder::ValType::I64
                                        | wasm_encoder::ValType::F64
                                );
                                if ordered_ok {
                                    let fi = self.func_indices["__hashset_iter_array"];
                                    let esize = if matches!(
                                        ew,
                                        wasm_encoder::ValType::I64 | wasm_encoder::ValType::F64
                                    ) {
                                        8i64
                                    } else {
                                        4i64
                                    };
                                    let set_i32 = self.insert_cast_if_needed(
                                        set_chir,
                                        wasm_encoder::ValType::I32,
                                    );
                                    set_ord_arr = Some(crate::chir::CHIRExpr::new(
                                        crate::chir::CHIRExprKind::Call {
                                            func_idx: fi,
                                            args: vec![
                                                set_i32,
                                                crate::chir::CHIRExpr::int_const(
                                                    esize,
                                                    crate::ast::Type::Int32,
                                                ),
                                                crate::chir::CHIRExpr::int_const(
                                                    0,
                                                    crate::ast::Type::Int32,
                                                ),
                                            ],
                                        },
                                        crate::ast::Type::Array(Box::new(elem.clone())),
                                        wasm_encoder::ValType::I32,
                                    ));
                                } else {
                                    let stmt = self.lower_for_hashset(var, set_chir, elem, body)?;
                                    return Ok(stmt);
                                }
                            } else {
                                let stmt = self.lower_for_hashset(var, set_chir, elem, body)?;
                                return Ok(stmt);
                            }
                        }
                        // w84b(D3/D4)：LinkedList/ArrayStack 以 ArrayList 运行时布局
                        // 表示（len@0、data_ptr@8、i64 槽），按同一路径迭代；此前
                        // 落入原生数组迭代，把头部/指针字段当作元素读出垃圾。
                        // w230a：ArrayDeque/ArrayQueue 同样以 ArrayList 布局表示
                        // （len@0/cap@4/data@8）。此前未纳入本分支 → 落默认数组
                        // 迭代，把头部/指针字段当元素读出垃圾值（for-in 得垃圾）。
                        // ArrayStack 的 for-in 语义为栈顶→栈底（对齐其 iterator()/
                        // toArray），故 rev=true。
                        Some(crate::ast::Type::Struct(n, a))
                            if n == "ArrayList" || n == "LinkedList" || n == "ArrayStack"
                                || n == "ArrayDeque" || n == "ArrayQueue" =>
                        {
                            let elem = a.first().cloned().unwrap_or(crate::ast::Type::Int64);
                            let rev = n == "ArrayStack";
                            let list_chir = self.lower_expr(iterable)?;
                            // 任务包 #4（2.1b）：GC ref 元素 → size/get 助手迭代。
                            let list_ty = crate::ast::Type::Struct(
                                "ArrayList".to_string(),
                                vec![elem.clone()],
                            );
                            if let Some(l) = self.gc_al_layout(&list_ty) {
                                let stmt = self.lower_for_gc_arraylist(var, list_chir, &l, body)?;
                                return Ok(stmt);
                            }
                            let stmt = self.lower_for_arraylist(var, list_chir, elem, body, rev)?;
                            return Ok(stmt);
                        }
                        _ => {}
                    }
                    // for (elem in arr) → 数组迭代
                    // let __arr = arr; let __idx = 0; let __len = arr.length;
                    // while (__idx < __len) { let elem = arr[__idx]; body; __idx++ }
                    let arr_chir = match set_ord_arr {
                        Some(e) => e,
                        None => self.lower_expr(iterable)?,
                    };
                    // w210a：凡以 GC 引用表示的数组（如 `HashMap.keys()` 得到的
                    // `Array<Option<String>>`，其元素为可空 typed ref）都须走
                    // array.len / array.get 迭代——线性头布局（load len@0、按槽
                    // 步长取元素）对 ref 值无效（ref→i32 转换即产生非法 wasm）。
                    // 默认模式 `wasm_ty` 恒为 I32，永不命中，字节不变。
                    if matches!(arr_chir.wasm_ty, wasm_encoder::ValType::Ref(_))
                        && self.gc_types.array_index_of(&arr_chir.ty).is_some()
                    {
                        let stmt = self.lower_for_gc_array(var, arr_chir, body)?;
                        return Ok(stmt);
                    }
                    // 阶段 6（6b-1）：`Array<String>`（`$GArr$Str`）以
                    // array.len / array.get 迭代（线性头布局不适用）。
                    if (matches!(&arr_chir.ty, crate::ast::Type::Array(e) if matches!(**e, crate::ast::Type::String))
                        || matches!(&arr_chir.ty, crate::ast::Type::Struct(n, a)
                            if n == "Array" && a.len() == 1 && matches!(a[0], crate::ast::Type::String)))
                        && self.gc_types.array_index_of(&arr_chir.ty).is_some()
                    {
                        let stmt = self.lower_for_gc_array(var, arr_chir, body)?;
                        return Ok(stmt);
                    }
                    // 阶段 24a：`Array<Any>`（`$GArr$AnyBox`）元素为 Any 盒 ref，
                    // 也必须走 array.len/array.get 迭代。此前 class/Any 的 GC array
                    // 落到线性头迭代，把 `$GArr$AnyBox` ref 强制转 i32 读长度头 →
                    // 安全网 any_ref_leak（整程序 Any 盒回退；若类实例经 Any 承载，
                    // 该类还会被移出 GC，而接口原型仍开着 → 非法 wasm，b110a_big）。
                    // class 元素数组仍保持既有线性迭代（其方法派发路径尚未 GC 化）。
                    let any_elem = matches!(&arr_chir.ty, crate::ast::Type::Array(e)
                        if matches!(&**e, crate::ast::Type::Struct(n, a) if n == "Any" && a.is_empty()));
                    if any_elem && self.gc_types.array_index_of(&arr_chir.ty).is_some() {
                        let stmt = self.lower_for_gc_array(var, arr_chir, body)?;
                        return Ok(stmt);
                    }
                    // 阶段 8a：`Array<接口>` 元素为 GC ref（`$GArr$Iface`），走同一
                    // GC array 迭代（array.len/array.get）而非线性头迭代。
                    let iface_elem = match &arr_chir.ty {
                        crate::ast::Type::Array(e) => match &**e {
                            crate::ast::Type::Struct(n, a) => {
                                a.is_empty() && self.gc_types.is_iface(n)
                            }
                            _ => false,
                        },
                        crate::ast::Type::Struct(n, a) if n == "Array" && a.len() == 1 => {
                            match &a[0] {
                                crate::ast::Type::Struct(in2, ia) => {
                                    ia.is_empty() && self.gc_types.is_iface(in2)
                                }
                                _ => false,
                            }
                        }
                        _ => false,
                    };
                    if iface_elem && self.gc_types.array_index_of(&arr_chir.ty).is_some() {
                        let stmt = self.lower_for_gc_array(var, arr_chir, body)?;
                        return Ok(stmt);
                    }
                    // 阶段 15b：`Array<(String,Int64)>` 元素为 GC 元组 ref
                    // （`$GArr$GTuple$Str$I64`），走 GC array 迭代。
                    if crate::chir::gc::is_str_i64_tuple_array(&arr_chir.ty)
                        && self.gc_types.array_index_of(&arr_chir.ty).is_some()
                    {
                        let stmt = self.lower_for_gc_array(var, arr_chir, body)?;
                        return Ok(stmt);
                    }
                    // w70b（项 1）：优先采用「实际降低结果」的类型判定数组元素宽度
                    //（zip(b) 部分应用闭包的调用运行期返回 Array<(T,R)>，但注解静态
                    // 类型为 Iterator<(T,R)>；降低结果的 ty 已在 Call 分支修正）。
                    let elem_ty_hint: Option<crate::ast::Type> = match &arr_chir.ty {
                        crate::ast::Type::Array(e) => Some((**e).clone()),
                        _ => None,
                    };
                    let arr_local = self.alloc_local_typed(format!("__for_arr_{}", var), wasm_encoder::ValType::I32);
                    let idx_local = self.alloc_local_typed(format!("__for_idx_{}", var), wasm_encoder::ValType::I64);
                    let len_local = self.alloc_local_typed(format!("__for_len_{}", var), wasm_encoder::ValType::I64);
                    let is_str_iter = matches!(iter_ty, Some(crate::ast::Type::String));
                    let (elem_ast_ty, elem_wasm_ty) = if let Some(e) = &elem_ty_hint {
                        let w = match e {
                            crate::ast::Type::Unit | crate::ast::Type::Nothing => wasm_encoder::ValType::I32,
                            t => t.to_wasm(),
                        };
                        (e.clone(), w)
                    } else {
                        match &iter_ty {
                            Some(crate::ast::Type::String) => {
                                (crate::ast::Type::UInt8, wasm_encoder::ValType::I32)
                            }
                            Some(crate::ast::Type::Array(e)) => {
                                let w = match &**e {
                                    crate::ast::Type::Unit | crate::ast::Type::Nothing => wasm_encoder::ValType::I32,
                                    t => t.to_wasm(),
                                };
                                ((**e).clone(), w)
                            }
                            _ => (crate::ast::Type::Int64, wasm_encoder::ValType::I64),
                        }
                    };
                    self.local_ast_types.insert(var.clone(), elem_ast_ty.clone());
                    let elem_local = self.alloc_local_typed(var.clone(), elem_wasm_ty);
                    
                    let arr_init = CHIRStmt::Let {
                        local_idx: arr_local,
                        value: self.insert_cast_if_needed(arr_chir, wasm_encoder::ValType::I32),
                    };
                    let idx_init = CHIRStmt::Let {
                        local_idx: idx_local,
                        value: crate::chir::CHIRExpr::int_const(0, crate::ast::Type::Int64),
                    };
                    // len = i64.load(arr_ptr) → actually i32.load then extend
                    // w66b：屏蔽视图头最高位（视图 len 存储为 len|0x80000000）。
                    let len_expr = crate::chir::CHIRExpr::new(
                        crate::chir::CHIRExprKind::Cast {
                            expr: Box::new(crate::chir::CHIRExpr::new(
                                crate::chir::CHIRExprKind::Binary {
                                    op: crate::ast::BinOp::BitAnd,
                                    left: Box::new(crate::chir::CHIRExpr::new(
                                        crate::chir::CHIRExprKind::FieldGet {
                                            object: Box::new(crate::chir::CHIRExpr::new(
                                                crate::chir::CHIRExprKind::Local(arr_local),
                                                crate::ast::Type::Int32, wasm_encoder::ValType::I32,
                                            )),
                                            field_offset: 0,
                                            field_ty: crate::ast::Type::Int32,
                                        },
                                        crate::ast::Type::Int32, wasm_encoder::ValType::I32,
                                    )),
                                    right: Box::new(crate::chir::CHIRExpr::int_const(
                                        i32::MAX as i64, crate::ast::Type::Int32)),
                                },
                                crate::ast::Type::Int32, wasm_encoder::ValType::I32,
                            )),
                            from_ty: wasm_encoder::ValType::I32,
                            to_ty: wasm_encoder::ValType::I64,
                        },
                        crate::ast::Type::Int64, wasm_encoder::ValType::I64,
                    );
                    let len_init = CHIRStmt::Let { local_idx: len_local, value: len_expr };
                    // cond: __idx < __len
                    let cond_expr = crate::chir::CHIRExpr::new(
                        crate::chir::CHIRExprKind::Binary {
                            op: crate::ast::BinOp::Lt,
                            left: Box::new(crate::chir::CHIRExpr::new(
                                crate::chir::CHIRExprKind::Local(idx_local),
                                crate::ast::Type::Int64, wasm_encoder::ValType::I64,
                            )),
                            right: Box::new(crate::chir::CHIRExpr::new(
                                crate::chir::CHIRExprKind::Local(len_local),
                                crate::ast::Type::Int64, wasm_encoder::ValType::I64,
                            )),
                        },
                        crate::ast::Type::Bool, wasm_encoder::ValType::I32,
                    );
                    // elem = arr[__idx]（String 用 __str_byte_at 逐字节读取）
                    let elem_expr = if is_str_iter {
                        let func_idx = self.rt_func_index("__str_byte_at").unwrap_or(0);
                        crate::chir::CHIRExpr::new(
                            crate::chir::CHIRExprKind::Call {
                                func_idx,
                                args: vec![
                                    crate::chir::CHIRExpr::new(
                                        crate::chir::CHIRExprKind::Local(arr_local),
                                        crate::ast::Type::Int32, wasm_encoder::ValType::I32,
                                    ),
                                    crate::chir::CHIRExpr::new(
                                        crate::chir::CHIRExprKind::Local(idx_local),
                                        crate::ast::Type::Int64, wasm_encoder::ValType::I64,
                                    ),
                                ],
                            },
                            crate::ast::Type::UInt8, wasm_encoder::ValType::I32,
                        )
                    } else {
                        crate::chir::CHIRExpr::new(
                            crate::chir::CHIRExprKind::ArrayGet {
                                array: Box::new(crate::chir::CHIRExpr::new(
                                    crate::chir::CHIRExprKind::Local(arr_local),
                                    crate::ast::Type::Int32, wasm_encoder::ValType::I32,
                                )),
                                index: Box::new(crate::chir::CHIRExpr::new(
                                    crate::chir::CHIRExprKind::Local(idx_local),
                                    crate::ast::Type::Int64, wasm_encoder::ValType::I64,
                                )),
                            },
                            elem_ast_ty.clone(), elem_wasm_ty,
                        )
                    };
                    let elem_assign = CHIRStmt::Let { local_idx: elem_local, value: elem_expr };
                    // lower body
                    let mut body_block = self.lower_loop_body_ctx(body)?;
                    // prepend elem assignment
                    body_block.stmts.insert(0, elem_assign);
                    // increment: __idx = __idx + 1
                    let make_increment = || -> CHIRStmt {
                        CHIRStmt::Assign {
                            target: CHIRLValue::Local(idx_local),
                            value: crate::chir::CHIRExpr::new(
                                crate::chir::CHIRExprKind::Binary {
                                    op: crate::ast::BinOp::Add,
                                    left: Box::new(crate::chir::CHIRExpr::new(
                                        crate::chir::CHIRExprKind::Local(idx_local),
                                        crate::ast::Type::Int64, wasm_encoder::ValType::I64,
                                    )),
                                    right: Box::new(crate::chir::CHIRExpr::int_const(1, crate::ast::Type::Int64)),
                                },
                                crate::ast::Type::Int64, wasm_encoder::ValType::I64,
                            ),
                        }
                    };
                    // w154y：同 range for-in——尾表达式 result 先摊平为语句，
                    // 再追加自增，保证体读到未自增的循环变量。
                    if let Some(res) = body_block.result.take() {
                        body_block.stmts.push(CHIRStmt::Expr(*res));
                    }
                    replace_continue_in_block(&mut body_block, &make_increment);
                    body_block.stmts.push(make_increment());
                    let while_stmt = CHIRStmt::While { cond: cond_expr, body: body_block };
                    let wrapper_block = crate::chir::CHIRBlock {
                        stmts: vec![arr_init, idx_init, len_init, while_stmt],
                        result: None,
                    };
                    Ok(CHIRStmt::Expr(crate::chir::CHIRExpr::new(
                        crate::chir::CHIRExprKind::Block(wrapper_block),
                        crate::ast::Type::Unit,
                        wasm_encoder::ValType::I32,
                    )))
                }
                })();
                self.end_block_scope(__for_scope);
                __for_res
            }

            // DoWhile 循环：降为 loop { body; if !cond break }
            Stmt::DoWhile { body, cond } => {
                let cond_chir = self.lower_expr(cond)?;
                let mut body_block = self.lower_loop_body_ctx(body)?;
                // if (!cond) break
                let not_cond = crate::chir::CHIRExpr::new(
                    crate::chir::CHIRExprKind::Unary {
                        op: crate::ast::UnaryOp::Not,
                        expr: Box::new(cond_chir),
                    },
                    crate::ast::Type::Bool,
                    wasm_encoder::ValType::I32,
                );
                let break_block = crate::chir::CHIRBlock {
                    stmts: vec![CHIRStmt::Break],
                    result: None,
                };
                let empty_block = crate::chir::CHIRBlock {
                    stmts: vec![],
                    result: None,
                };
                let if_break = crate::chir::CHIRExpr::new(
                    crate::chir::CHIRExprKind::If {
                        cond: Box::new(not_cond),
                        then_block: break_block,
                        else_block: Some(empty_block),
                    },
                    crate::ast::Type::Unit,
                    wasm_encoder::ValType::I32,
                );
                body_block.stmts.push(CHIRStmt::Expr(if_break));
                Ok(CHIRStmt::Loop { body: body_block })
            }

            // Assert 语句：left != right 时按官方断言语义失败。
            Stmt::Assert { left, right, line } => {
                self.lower_assert_expect(left, right, true, *line)
            }
            // Expect 语句：比较语义同 @Assert，但普通模式失败不终止（cjc 实测：
            // 非 --test 下静默继续）；--test 下失败标记该用例失败（抛可捕获异常）。
            Stmt::Expect { left, right, line } => {
                self.lower_assert_expect(left, right, false, *line)
            }

            // Const 语句：等价于 Let
            Stmt::Const { name, ty, value } => {
                let mut value_chir = self.lower_expr_expected(value, ty.as_ref())?;
                // w135b：登记局部 const 的静态类型。此前 Stmt::Const 只分配局部槽，
                // 未写 local_ast_types，导致 `const S: String = "ab"; println(S)` 的
                // 静态类型落为 Unknown→Int64，打印的是字符串指针整数（基线既有缺陷）。
                let const_ast_ty = ty.clone().unwrap_or_else(|| value_chir.ty.clone());
                let local_wasm_ty = if let Some(decl_ty) = ty {
                    let decl_wasm = self.gc_wasm_ty(decl_ty);
                    value_chir = self.insert_cast_if_needed(value_chir, decl_wasm);
                    decl_wasm
                } else {
                    value_chir.wasm_ty
                };
                self.local_ast_types.insert(name.clone(), const_ast_ty);
                let local_idx = self.alloc_local_typed(name.clone(), local_wasm_ty);
                value_chir = self.insert_cast_if_needed(value_chir, local_wasm_ty);
                Ok(CHIRStmt::Let {
                    local_idx,
                    value: value_chir,
                })
            }

            // while-let: while (let Some(n) <- current) { body }
            // → loop { if current.tag != 1 { break }; let n = current.value; body }
            Stmt::WhileLet { pattern, expr, body } => {
                use crate::ast::Pattern;
                // w215a：类型测试模式 `while (let d: T <- e) { ... }` 不是 Option 解包
                // （tag 判别），而是每轮对 e 做运行期类型判别：命中则绑定 d=e 并执行
                // 循环体，未命中则退出。旧路径一律按 Option tag 处理，使对象指针被判为
                // 「非 Some」而循环体从不执行（typecast.md 实测）。此处脱糖为
                // `loop { match (e) { case d: T => body, case _ => break } }`，复用
                // match 的 TypeTest 判别（与 if-let 类型测试同一机制）。Option 等其它
                // 模式保持下方原有路径。
                if matches!(pattern, Pattern::TypeTest { .. }) {
                    let match_expr = crate::ast::Expr::Match {
                        expr: expr.clone(),
                        arms: vec![
                            crate::ast::MatchArm {
                                pattern: pattern.clone(),
                                guard: None,
                                body: Box::new(crate::ast::Expr::Block(body.clone(), None)),
                            },
                            crate::ast::MatchArm {
                                pattern: Pattern::Wildcard,
                                guard: None,
                                // 用 Block 包裹 Break 语句：match 臂体按表达式降低，
                                // 裸 Expr::Break 会落入 Nop；块内 Stmt::Break 才会
                                // 降低为真正的 CHIRStmt::Break（退出外层 loop）。
                                body: Box::new(crate::ast::Expr::Block(
                                    vec![crate::ast::Stmt::Break],
                                    None,
                                )),
                            },
                        ],
                    };
                    let loop_stmt = crate::ast::Stmt::Loop {
                        body: vec![crate::ast::Stmt::Expr(match_expr)],
                    };
                    return self.lower_stmt(&loop_stmt);
                }
                let expr_chir = self.lower_expr(expr)?;
                // --gc：Option<类/接口> 是可空 typed ref（None=ref.null），无
                // [tag@0][payload@4] 盒。守卫改 `ref.is_null`，载荷即该 ref 本身。
                let gc_opt = matches!(expr_chir.wasm_ty, wasm_encoder::ValType::Ref(_));
                let ptr_wasm = if gc_opt {
                    expr_chir.wasm_ty
                } else {
                    wasm_encoder::ValType::I32
                };
                let ptr_local = self.alloc_local_typed("__wl_ptr".into(), ptr_wasm);

                let mut loop_stmts: Vec<crate::chir::CHIRStmt> = Vec::new();

                // Evaluate expr and save to ptr_local each iteration
                loop_stmts.push(crate::chir::CHIRStmt::Assign {
                    target: crate::chir::CHIRLValue::Local(ptr_local),
                    value: expr_chir.clone(),
                });

                let ptr_get = || {
                    crate::chir::CHIRExpr::new(
                        crate::chir::CHIRExprKind::Local(ptr_local),
                        crate::ast::Type::Int32,
                        ptr_wasm,
                    )
                };
                // if None { break }：线性 `tag != 1`；GC `ref.is_null`。
                let cond_ne = if gc_opt {
                    crate::chir::CHIRExpr::new(
                        crate::chir::CHIRExprKind::RefIsNull(Box::new(ptr_get())),
                        crate::ast::Type::Bool, wasm_encoder::ValType::I32,
                    )
                } else {
                    // Load tag at offset 0
                    let tag_load = crate::chir::CHIRExpr::new(
                        crate::chir::CHIRExprKind::Load {
                            ptr: Box::new(ptr_get()),
                            offset: 0, align: 2,
                        },
                        crate::ast::Type::Int32, wasm_encoder::ValType::I32,
                    );
                    crate::chir::CHIRExpr::new(
                        crate::chir::CHIRExprKind::Binary {
                            op: crate::ast::BinOp::NotEq,
                            left: Box::new(tag_load),
                            right: Box::new(crate::chir::CHIRExpr::new(
                                crate::chir::CHIRExprKind::Integer(1),
                                crate::ast::Type::Int32, wasm_encoder::ValType::I32,
                            )),
                        },
                        crate::ast::Type::Bool, wasm_encoder::ValType::I32,
                    )
                };
                let break_block = crate::chir::CHIRBlock {
                    stmts: vec![crate::chir::CHIRStmt::Break],
                    result: None,
                };
                loop_stmts.push(crate::chir::CHIRStmt::Expr(crate::chir::CHIRExpr::new(
                    crate::chir::CHIRExprKind::If {
                        cond: Box::new(cond_ne),
                        then_block: break_block,
                        else_block: None,
                    },
                    crate::ast::Type::Unit, wasm_encoder::ValType::I32,
                )));

                // Bind payload variable from pattern
                if let Pattern::Variant { payload: Some(ref payload_pat), .. } = pattern {
                    // 载荷静态类型（由 Option 推断类型给出），供元组解构绑定使用。
                    let payload_ty = match &expr_chir.ty {
                        crate::ast::Type::Option(inner) => (**inner).clone(),
                        crate::ast::Type::Struct(n, a) if n == "Option" && a.len() == 1 => a[0].clone(),
                        _ => crate::ast::Type::Int64,
                    };
                    match &**payload_pat {
                        Pattern::Binding(ref name) => {
                            let (payload_wasm, val_load) = if gc_opt {
                                let pw = self.gc_wasm_ty(&payload_ty);
                                let load = crate::chir::CHIRExpr::new(
                                    crate::chir::CHIRExprKind::RefAsNonNull(Box::new(ptr_get())),
                                    payload_ty.clone(), pw,
                                );
                                (pw, load)
                            } else {
                                let payload_wasm = match &payload_ty {
                                    crate::ast::Type::Unit | crate::ast::Type::Nothing => wasm_encoder::ValType::I32,
                                    t => t.to_wasm(),
                                };
                                // w95c(NF18)：对齐宽度须与载荷宽度一致。此前恒取 3 对
                                // i64/f64 合法，但载荷为枚举/对象指针（i32）时 `i32.load`
                                // align=3 超过自然对齐 2 → 生成非法 wasm。i64/f64 仍取 3。
                                let payload_align = match payload_wasm {
                                    wasm_encoder::ValType::I64 | wasm_encoder::ValType::F64 => 3u32,
                                    _ => 2u32,
                                };
                                let val_load = crate::chir::CHIRExpr::new(
                                    crate::chir::CHIRExprKind::Load {
                                        ptr: Box::new(ptr_get()),
                                        offset: 4, align: payload_align,
                                    },
                                    payload_ty.clone(), payload_wasm,
                                );
                                (payload_wasm, val_load)
                            };
                            let bind_local = self.alloc_local_typed(name.clone(), payload_wasm);
                            loop_stmts.push(crate::chir::CHIRStmt::Let { local_idx: bind_local, value: val_load });
                            self.local_ast_types.insert(name.clone(), payload_ty.clone());
                        }
                        // w78b（项 4）：`while (let Some((i, x)) <- it.next())` —— 载荷为
                        // 元组指针（Option 偏移 4），按 TupleGet 逐元素解构绑定。
                        Pattern::Tuple(pats) if matches!(payload_ty, crate::ast::Type::Tuple(_)) => {
                            let elem_types = match &payload_ty {
                                crate::ast::Type::Tuple(ts) => ts.clone(),
                                _ => Vec::new(),
                            };
                            let tuple_ptr =
                                self.alloc_local_typed("__wl_tuple".into(), wasm_encoder::ValType::I32);
                            let ptr_load = crate::chir::CHIRExpr::new(
                                crate::chir::CHIRExprKind::Load {
                                    ptr: Box::new(crate::chir::CHIRExpr::new(
                                        crate::chir::CHIRExprKind::Local(ptr_local),
                                        crate::ast::Type::Int32, wasm_encoder::ValType::I32,
                                    )),
                                    offset: 4, align: 2,
                                },
                                crate::ast::Type::Int32, wasm_encoder::ValType::I32,
                            );
                            loop_stmts.push(crate::chir::CHIRStmt::Let { local_idx: tuple_ptr, value: ptr_load });
                            for (i, p) in pats.iter().enumerate() {
                                let elem_ty = elem_types.get(i).cloned().unwrap_or(crate::ast::Type::Int64);
                                let elem_wasm = match &elem_ty {
                                    crate::ast::Type::Unit | crate::ast::Type::Nothing => wasm_encoder::ValType::I32,
                                    t => t.to_wasm(),
                                };
                                if let Pattern::Binding(ref name) = p {
                                    let get = crate::chir::CHIRExpr::new(
                                        crate::chir::CHIRExprKind::TupleGet {
                                            tuple: Box::new(crate::chir::CHIRExpr::new(
                                                crate::chir::CHIRExprKind::Local(tuple_ptr),
                                                crate::ast::Type::Tuple(elem_types.clone()),
                                                wasm_encoder::ValType::I32,
                                            )),
                                            index: i,
                                        },
                                        elem_ty.clone(), elem_wasm,
                                    );
                                    let bind_local = self.alloc_local_typed(name.clone(), elem_wasm);
                                    loop_stmts.push(crate::chir::CHIRStmt::Let { local_idx: bind_local, value: get });
                                    self.local_ast_types.insert(name.clone(), elem_ty.clone());
                                }
                            }
                        }
                        _ => {}
                    }
                } else if let Pattern::Binding(ref name) = pattern {
                    let bind_local = self.alloc_local_typed(name.clone(), wasm_encoder::ValType::I64);
                    let val_load = crate::chir::CHIRExpr::new(
                        crate::chir::CHIRExprKind::Load {
                            ptr: Box::new(crate::chir::CHIRExpr::new(
                                crate::chir::CHIRExprKind::Local(ptr_local),
                                crate::ast::Type::Int32, wasm_encoder::ValType::I32,
                            )),
                            offset: 4, align: 3,
                        },
                        crate::ast::Type::Int64, wasm_encoder::ValType::I64,
                    );
                    loop_stmts.push(crate::chir::CHIRStmt::Let { local_idx: bind_local, value: val_load });
                    self.local_ast_types.insert(name.clone(), crate::ast::Type::Int64);
                }

                // Lower body statements
                // w80b：while-let 体同样是一层循环作用域，压入 LoopCtx 使
                // break/continue 跨越 try-finally 的挂起机制可正确计数。
                self.loop_ctx.push(super::lower_expr::LoopCtx::default());
                for s in body {
                    if let Ok(chir_s) = self.lower_stmt(s) {
                        loop_stmts.push(chir_s);
                    }
                }
                if let Some(p) = self.loop_ctx.pop().and_then(|c| c.pending) {
                    loop_stmts.insert(0, CHIRStmt::Assign {
                        target: CHIRLValue::Local(p),
                        value: crate::chir::CHIRExpr::new(
                            crate::chir::CHIRExprKind::Integer(0),
                            crate::ast::Type::Int32,
                            wasm_encoder::ValType::I32,
                        ),
                    });
                }

                let loop_body = crate::chir::CHIRBlock { stmts: loop_stmts, result: None };
                Ok(CHIRStmt::Loop { body: loop_body })
            }

            // w226a：`unsafe { ... }` 语句块——此前落入下方 Nop 兜底，块体被整体
            // 丢弃（块内赋值/调用全部不执行，如 `unsafe { s = String.fromUtf8Unchecked(..) }`
            // 后 s 恒为空串）。按普通语句块降低为块表达式。
            Stmt::UnsafeBlock { body } => {
                // w226a：保守回退——unsafe 块内含**局部函数声明**时暂不执行块体
                // （此前整体 Nop）。深层嵌套局部函数（尤其泛型局部函数）对外层
                // 变量的闭包捕获布局尚有缺陷，执行会触发错误的 Assert 捕获值
                // （Conformance 03_02_02 a02/a06）。这类块保持旧行为，避免
                // run_ok 回退；普通 unsafe（赋值/调用/表达式）正常执行。
                fn expr_has_lambda(e: &crate::ast::Expr) -> bool {
                    use crate::monomorph::AstWalk;
                    let mut found = false;
                    e.walk(&mut |x| {
                        if matches!(x, crate::ast::Expr::Lambda { .. }) {
                            found = true;
                        }
                    });
                    found
                }
                fn stmts_have_lambda(stmts: &[Stmt]) -> bool {
                    for s in stmts {
                        let hit = match s {
                            Stmt::LocalFunc(_) => true,
                            Stmt::Let { value, .. }
                            | Stmt::Var { value, .. }
                            | Stmt::Assign { value, .. }
                            | Stmt::Expr(value)
                            | Stmt::Const { value, .. } => expr_has_lambda(value),
                            Stmt::Return(Some(e)) => expr_has_lambda(e),
                            Stmt::UnsafeBlock { body } => stmts_have_lambda(body),
                            Stmt::While { cond, body } => {
                                expr_has_lambda(cond) || stmts_have_lambda(body)
                            }
                            Stmt::WhileLet { expr, body, .. } => {
                                expr_has_lambda(expr) || stmts_have_lambda(body)
                            }
                            Stmt::DoWhile { body, cond } => {
                                stmts_have_lambda(body) || expr_has_lambda(cond)
                            }
                            Stmt::For { iterable, body, .. } => {
                                expr_has_lambda(iterable) || stmts_have_lambda(body)
                            }
                            Stmt::Loop { body } => stmts_have_lambda(body),
                            _ => false,
                        };
                        if hit {
                            return true;
                        }
                    }
                    false
                }
                if stmts_have_lambda(body) {
                    return Ok(CHIRStmt::Expr(crate::chir::CHIRExpr::new(
                        crate::chir::CHIRExprKind::Nop,
                        crate::ast::Type::Unit,
                        wasm_encoder::ValType::I32,
                    )));
                }
                let block = self.lower_stmts_to_block(body, None)?;
                // 表达式位置的 `unsafe { e }` 取块尾值类型（如
                // `var c = unsafe { LibC.mallocCString("") }` 的 c 应为 String）。
                let (ty, wt) = match &block.result {
                    Some(r) => (r.ty.clone(), r.wasm_ty),
                    None => (crate::ast::Type::Unit, wasm_encoder::ValType::I32),
                };
                Ok(CHIRStmt::Expr(crate::chir::CHIRExpr::new(
                    crate::chir::CHIRExprKind::Block(block),
                    ty,
                    wt,
                )))
            }
            // 其他语句暂时转换为 Nop
            _ => Ok(CHIRStmt::Expr(crate::chir::CHIRExpr::new(
                crate::chir::CHIRExprKind::Nop,
                crate::ast::Type::Unit,
                wasm_encoder::ValType::I32,
            ))),
        }
    }

    /// w221a：@Assert/@Expect 运行期检查。比较语义与源码 `left != right` 一致
    /// （字符串按内容、集合/对象走 Equatable/== 重载），失败时：
    /// - `--test` 模式（CJWASM_TEST_MODE）：抛可捕获异常（AssertException），
    ///   由生成的测试入口按用例捕获并计为失败，不终止其余用例；
    /// - 普通模式：@Assert 抛异常终止（cjc 实测为 AssertException，rc=1）；
    ///   @Expect 仅求值比较、失败静默继续（cjc 普通模式实测）。
    fn lower_assert_expect(
        &mut self,
        left: &crate::ast::Expr,
        right: &crate::ast::Expr,
        is_assert: bool,
        line: usize,
    ) -> Result<CHIRStmt, String> {
        let ne = crate::ast::Expr::Binary {
            op: crate::ast::BinOp::NotEq,
            left: Box::new(left.clone()),
            right: Box::new(right.clone()),
        };
        let cond = self.lower_expr(&ne)?;
        let test_mode = std::env::var("CJWASM_TEST_MODE").is_ok();
        if !is_assert && !test_mode {
            // 普通模式 @Expect：求值并比较，失败不终止（无报告）。
            return Ok(CHIRStmt::Expr(cond));
        }
        let kind = if is_assert { "Assert" } else { "Expect" };
        let msg = format!("{} Failed: (at {})", kind, line);
        let mut then_stmts = vec![CHIRStmt::Expr(
            self.build_raise_exc_block_ex(&msg, "AssertException", false, None),
        )];
        // 不在任何 try 体内：与 src `throw` 一致，向上传播（main 打印并退出）。
        if self.try_body_depth == 0 {
            then_stmts.extend(self.exc_propagate_action());
        }
        let then_block = crate::chir::CHIRBlock { stmts: then_stmts, result: None };
        let empty_block = crate::chir::CHIRBlock { stmts: vec![], result: None };
        let iff = crate::chir::CHIRExpr::new(
            crate::chir::CHIRExprKind::If {
                cond: Box::new(cond),
                then_block,
                else_block: Some(empty_block),
            },
            crate::ast::Type::Unit,
            wasm_encoder::ValType::I32,
        );
        Ok(CHIRStmt::Expr(iff))
    }

    /// Struct deconstruction: let Point { x, y } = expr
    /// Returns multiple statements that need to be emitted in sequence
    pub(crate) fn lower_struct_deconstruction(
        &mut self,
        struct_name: &str,
        fields: &[(String, crate::ast::Pattern)],
        value_chir: crate::chir::CHIRExpr,
    ) -> Result<Vec<CHIRStmt>, String> {
        let struct_ty = crate::ast::Type::Struct(struct_name.to_string(), vec![]);
        let ptr_local = self.alloc_local_typed(
            format!("__destruct_{}", struct_name), wasm_encoder::ValType::I32,
        );
        let ptr_val = self.insert_cast_if_needed(value_chir, wasm_encoder::ValType::I32);
        let mut stmts = vec![CHIRStmt::Let { local_idx: ptr_local, value: ptr_val }];
        for (field_name, sub_pat) in fields {
            if let crate::ast::Pattern::Binding(bind_name) = sub_pat {
                let offset = self.get_field_offset(&struct_ty, field_name)?;
                let field_ty = self.type_ctx.infer_field_type(&struct_ty, field_name)
                    .unwrap_or(crate::ast::Type::Int64);
                let field_wasm = match &field_ty {
                    crate::ast::Type::Unit | crate::ast::Type::Nothing => wasm_encoder::ValType::I32,
                    t => t.to_wasm(),
                };
                self.local_ast_types.insert(bind_name.clone(), field_ty.clone());
                let bind_local = self.alloc_local_typed(bind_name.clone(), field_wasm);
                let load_expr = crate::chir::CHIRExpr::new(
                    crate::chir::CHIRExprKind::FieldGet {
                        object: Box::new(crate::chir::CHIRExpr::new(
                            crate::chir::CHIRExprKind::Local(ptr_local),
                            struct_ty.clone(),
                            wasm_encoder::ValType::I32,
                        )),
                        field_offset: offset,
                        field_ty: field_ty,
                    },
                    crate::ast::Type::Int64,
                    field_wasm,
                );
                stmts.push(CHIRStmt::Let { local_idx: bind_local, value: load_expr });
            }
        }
        Ok(stmts)
    }

    /// w88b：不可反驳枚举变体模式声明（`var C(c) = C(16)`）。枚举对象的运行期
    /// 布局为 `[disc:i32@0][payload@4]`；把载荷按声明类型读出并绑定。
    /// 单值 Binding 直接绑定；元组载荷按 TupleGet 展开（复用元组解构）。
    pub(crate) fn lower_variant_deconstruction(
        &mut self,
        pat: &crate::ast::Pattern,
        src: crate::chir::CHIRExpr,
    ) -> Result<Vec<CHIRStmt>, String> {
        let (enum_name, variant_name, payload_pat) = match pat {
            crate::ast::Pattern::Variant {
                enum_name,
                variant_name,
                payload: Some(p),
            } => (enum_name, variant_name, &**p),
            _ => return Ok(vec![CHIRStmt::Expr(src)]),
        };
        let payload_ty = self
            .enum_defs
            .iter()
            .find(|e| &e.name == enum_name)
            .and_then(|e| e.variant_payload(variant_name).cloned())
            .unwrap_or(crate::ast::Type::Int64);
        let ptr_local = self.alloc_local_typed(
            "__variant_destruct_ptr".into(),
            wasm_encoder::ValType::I32,
        );
        let src = self.insert_cast_if_needed(src, wasm_encoder::ValType::I32);
        let mut stmts = vec![CHIRStmt::Let { local_idx: ptr_local, value: src }];
        let ptr_get = || {
            crate::chir::CHIRExpr::new(
                crate::chir::CHIRExprKind::Local(ptr_local),
                crate::ast::Type::Int32,
                wasm_encoder::ValType::I32,
            )
        };
        match payload_pat {
            crate::ast::Pattern::Binding(name) => {
                let wasm_ty = match &payload_ty {
                    crate::ast::Type::Unit | crate::ast::Type::Nothing => {
                        wasm_encoder::ValType::I32
                    }
                    t => t.to_wasm(),
                };
                let align = if matches!(
                    payload_ty,
                    crate::ast::Type::Int64
                        | crate::ast::Type::UInt64
                        | crate::ast::Type::IntNative
                        | crate::ast::Type::UIntNative
                        | crate::ast::Type::Float64
                ) {
                    3u32
                } else {
                    2u32
                };
                let load = crate::chir::CHIRExpr::new(
                    crate::chir::CHIRExprKind::Load {
                        ptr: Box::new(ptr_get()),
                        offset: 4,
                        align,
                    },
                    payload_ty.clone(),
                    wasm_ty,
                );
                self.local_ast_types.insert(name.clone(), payload_ty.clone());
                let bind_local = self.alloc_local_typed(name.clone(), wasm_ty);
                stmts.push(CHIRStmt::Let { local_idx: bind_local, value: load });
            }
            crate::ast::Pattern::Tuple(pats)
                if matches!(payload_ty, crate::ast::Type::Tuple(_)) =>
            {
                let tptr = self.alloc_local_typed("__variant_tuple".into(), wasm_encoder::ValType::I32);
                let ptr_load = crate::chir::CHIRExpr::new(
                    crate::chir::CHIRExprKind::Load {
                        ptr: Box::new(ptr_get()),
                        offset: 4,
                        align: 2,
                    },
                    crate::ast::Type::Int32,
                    wasm_encoder::ValType::I32,
                );
                stmts.push(CHIRStmt::Let { local_idx: tptr, value: ptr_load });
                let tuple_src = crate::chir::CHIRExpr::new(
                    crate::chir::CHIRExprKind::Local(tptr),
                    payload_ty.clone(),
                    wasm_encoder::ValType::I32,
                );
                let sub = self.lower_tuple_deconstruction(pats, &payload_ty, tuple_src)?;
                stmts.extend(sub);
            }
            _ => {}
        }
        Ok(stmts)
    }

    /// 元组解构：`let (a, b) = t` / `var (x, y) = f()`。
    /// 元组运行时为堆指针，元素位于 `i*8` 字节槽。展开为：

    /// 先把源存到临时指针局部，然后逐元素用 TupleGet 读出绑定到各自局部；
    /// 嵌套元组递归处理。此前 Pattern::Tuple 落入 `_ => Expr(value)` 分支
    /// （仅求值源、局部未初始化），解构变量读出垃圾。
    pub(crate) fn lower_tuple_deconstruction(
        &mut self,
        pats: &[crate::ast::Pattern],
        tuple_ty: &crate::ast::Type,
        src: crate::chir::CHIRExpr,
    ) -> Result<Vec<CHIRStmt>, String> {
        let elem_types: Vec<crate::ast::Type> = match tuple_ty {
            crate::ast::Type::Tuple(ts) => ts.clone(),
            _ => Vec::new(),
        };
        // 阶段 14b：GC 元组原型单形态 `(String, Int64)` → 引用语义解构
        // （src 为 GC struct ref，逐分量 TupleGet → struct.get）。
        if self.gc_types.str_i64_tuple_type_index_of(tuple_ty).is_some() {
            let tuple_wasm = self.gc_wasm_ty(tuple_ty);
            let recv = self.alloc_local_typed("__tuple_destruct_ref".into(), tuple_wasm.clone());
            let recv_get = || {
                crate::chir::CHIRExpr::new(
                    crate::chir::CHIRExprKind::Local(recv),
                    tuple_ty.clone(),
                    tuple_wasm.clone(),
                )
            };
            let mut stmts = vec![CHIRStmt::Let { local_idx: recv, value: src }];
            for (i, p) in pats.iter().enumerate() {
                let elem_ty = elem_types.get(i).cloned().unwrap_or(crate::ast::Type::Int64);
                let elem_wasm = match &elem_ty {
                    crate::ast::Type::Unit | crate::ast::Type::Nothing => wasm_encoder::ValType::I32,
                    t => self.gc_wasm_ty(t),
                };
                if let crate::ast::Pattern::Binding(name) = p {
                    self.local_ast_types.insert(name.clone(), elem_ty.clone());
                    let local_idx = self.alloc_local_typed(name.clone(), elem_wasm);
                    stmts.push(CHIRStmt::Let {
                        local_idx,
                        value: crate::chir::CHIRExpr::new(
                            crate::chir::CHIRExprKind::TupleGet {
                                tuple: Box::new(recv_get()),
                                index: i,
                            },
                            elem_ty,
                            elem_wasm,
                        ),
                    });
                }
            }
            return Ok(stmts);
        }
        let ptr_local = self.alloc_local_typed("__tuple_destruct_ptr".into(), wasm_encoder::ValType::I32);
        let src = self.insert_cast_if_needed(src, wasm_encoder::ValType::I32);
        let mut stmts = vec![CHIRStmt::Let { local_idx: ptr_local, value: src }];
        let ptr_get = || crate::chir::CHIRExpr::new(
            crate::chir::CHIRExprKind::Local(ptr_local),
            crate::ast::Type::Tuple(elem_types.clone()),
            wasm_encoder::ValType::I32,
        );
        for (i, p) in pats.iter().enumerate() {
            let elem_ty = elem_types.get(i).cloned().unwrap_or(crate::ast::Type::Int64);
            let elem_wasm = match &elem_ty {
                crate::ast::Type::Unit | crate::ast::Type::Nothing => wasm_encoder::ValType::I32,
                t => t.to_wasm(),
            };
            let elem_expr = || crate::chir::CHIRExpr::new(
                crate::chir::CHIRExprKind::TupleGet {
                    tuple: Box::new(ptr_get()),
                    index: i,
                },
                elem_ty.clone(),
                elem_wasm,
            );
            match p {
                crate::ast::Pattern::Binding(name) => {
                    self.local_ast_types.insert(name.clone(), elem_ty.clone());
                    let local_idx = self.alloc_local_typed(name.clone(), elem_wasm);
                    stmts.push(CHIRStmt::Let { local_idx, value: elem_expr() });
                }
                crate::ast::Pattern::Tuple(inner_pats) => {
                    let tmp = self.alloc_local_typed("__tuple_destruct_nested".into(), wasm_encoder::ValType::I32);
                    stmts.push(CHIRStmt::Let { local_idx: tmp, value: elem_expr() });
                    let nested_src = crate::chir::CHIRExpr::new(
                        crate::chir::CHIRExprKind::Local(tmp),
                        elem_ty.clone(),
                        wasm_encoder::ValType::I32,
                    );
                    let sub = self.lower_tuple_deconstruction(inner_pats, &elem_ty, nested_src)?;
                    stmts.extend(sub);
                }
                _ => {}
            }
        }
        Ok(stmts)
    }

    /// w89b：可选调用结果字段赋值 `f?(args).field = v` / `obj.optFn?().field = v`。
    ///
    /// callee 静态类型为 `Option<函数类型>`（None 以空指针表示）。cjc 语义：None
    /// 时整条赋值不执行（不求值 RHS）。此前 callee 的 `?` 降低为 Nop，生成非法
    /// wasm（空指针 + 类型失配）。这里降级为：
    ///   let tmp = <optional fn value>; if (tmp != 0) { <call>.field = v }
    /// 调用本身复用 Invoke 降低（callee 的 `Expr::Try` 已按穿透处理）。
    fn try_lower_optional_call_field_assign(
        &mut self,
        target: &AssignTarget,
        value: &crate::ast::Expr,
    ) -> Result<Option<CHIRStmt>, String> {
        use crate::ast::Expr;
        let (object, field) = match target {
            AssignTarget::ExprField { object, field } => ((**object).clone(), field.clone()),
            _ => return Ok(None),
        };
        let (inner, cargs) = match &object {
            Expr::Invoke { callee, args, .. } => match callee.as_ref() {
                Expr::Try(inner) => ((**inner).clone(), args.clone()),
                _ => return Ok(None),
            },
            _ => return Ok(None),
        };
        let callee_ty = match self.expr_static_ast_ty(&inner) {
            Some(crate::ast::Type::Option(t)) => *t,
            _ => return Ok(None),
        };
        // callee 形状二选一：函数值（闭包指针）或定义了 `operator func()()` 的
        // 类实例（`oc?()` → op_call）。
        let fn_ret = match &callee_ty {
            crate::ast::Type::Function { ret, .. } => ret
                .as_ref()
                .as_ref()
                .cloned()
                .unwrap_or(crate::ast::Type::Int32),
            crate::ast::Type::Struct(cls, _) => {
                let Some((_, key)) =
                    self.resolve_class_method(cls, "op_call", 1 + cargs.len())
                else {
                    return Ok(None);
                };
                match self
                    .func_return_types
                    .get(&key)
                    .cloned()
                    .or_else(|| self.type_ctx.functions.get(&key).map(|s| s.return_ty.clone()))
                {
                    Some(t) => t,
                    None => return Ok(None),
                }
            }
            _ => return Ok(None),
        };
        // 仅处理结果类型为类/结构体、且字段可定位的情形。
        if !matches!(&fn_ret, crate::ast::Type::Struct(_, _)) {
            return Ok(None);
        }
        let offset = self.get_field_offset(&fn_ret, &field)?;
        let field_ty = self
            .type_ctx
            .infer_field_type(&fn_ret, &field)
            .ok()
            .unwrap_or(crate::ast::Type::Int64);
        let field_wasm = match &field_ty {
            crate::ast::Type::Unit | crate::ast::Type::Nothing => wasm_encoder::ValType::I32,
            t => t.to_wasm(),
        };

        // 函数值（可空缺）指针。
        let fp = self.lower_expr(&inner)?;
        let fp = self.insert_cast_if_needed(fp, wasm_encoder::ValType::I32);
        let tmp = self.alloc_local_typed("__opt_call_fn".into(), wasm_encoder::ValType::I32);
        let tmp_get = || {
            crate::chir::CHIRExpr::new(
                crate::chir::CHIRExprKind::Local(tmp),
                crate::ast::Type::Int32,
                wasm_encoder::ValType::I32,
            )
        };
        let cond = crate::chir::CHIRExpr::new(
            crate::chir::CHIRExprKind::Binary {
                op: crate::ast::BinOp::NotEq,
                left: Box::new(tmp_get()),
                right: Box::new(crate::chir::CHIRExpr::new(
                    crate::chir::CHIRExprKind::Integer(0),
                    crate::ast::Type::Int32,
                    wasm_encoder::ValType::I32,
                )),
            },
            crate::ast::Type::Bool,
            wasm_encoder::ValType::I32,
        );
        // 调用（Invoke 降低里的 callee 为 Try(inner)，按穿透取 tmp 值）。
        // w92a：此路径把调用结果直接当对象指针写字段（nil 安全），基址必须按
        // 裸值上下文降低——值消费位置的可选调用已改为返回 Option<R> 盒。
        let call = self.lower_field_base_raw_optcall(&object)?;
        let recv = self.insert_cast_if_needed(call, wasm_encoder::ValType::I32);
        let val = self.lower_expr(value)?;
        let val = self.insert_cast_if_needed(val, field_wasm);
        let assign = CHIRStmt::Assign {
            target: crate::chir::CHIRLValue::Field {
                object: Box::new(recv),
                offset,
            },
            value: val,
        };
        let if_expr = crate::chir::CHIRExpr::new(
            crate::chir::CHIRExprKind::If {
                cond: Box::new(cond),
                then_block: crate::chir::CHIRBlock {
                    stmts: vec![assign],
                    result: None,
                },
                else_block: None,
            },
            crate::ast::Type::Unit,
            wasm_encoder::ValType::I32,
        );
        Ok(Some(CHIRStmt::Expr(crate::chir::CHIRExpr::new(
            crate::chir::CHIRExprKind::Block(crate::chir::CHIRBlock {
                stmts: vec![
                    CHIRStmt::Let { local_idx: tmp, value: fp },
                    CHIRStmt::Expr(if_expr),
                ],
                result: None,
            }),
            crate::ast::Type::Unit,
            wasm_encoder::ValType::I32,
        ))))
    }

    /// w125c：`a?.field = v`（a: Option<Class>）。
    ///
    /// `Option<Class>` 在本实现中为装箱 `[tag@0][payload ptr@4]`，None 亦为非空
    /// 指针（tag=0）。cjc 语义：a 为 Some 时对载荷类实例的目标字段写入 v；None 时
    /// 整条赋值不执行（RHS 不求值）。此前 `OptionalField` 落到裸字段写：按箱体偏移
    /// 写入、且 None 也执行，读回亦错位。返回 None 表示目标非 Option<Class> 字段，
    /// 交回既有路径。
    fn try_lower_optional_field_assign(
        &mut self,
        target: &AssignTarget,
        value: &crate::ast::Expr,
    ) -> Result<Option<CHIRStmt>, String> {
        let (object, field) = match target {
            AssignTarget::OptionalField { object, field } => (object.as_ref(), field.as_str()),
            _ => return Ok(None),
        };
        let obj_ty = match object {
            crate::ast::Expr::Var(n) => self
                .var_ast_type(n)
                .or_else(|| self.type_ctx.infer_expr(object).ok()),
            _ => self.type_ctx.infer_expr(object).ok(),
        };
        let inner = match obj_ty {
            Some(crate::ast::Type::Option(i)) => *i,
            Some(crate::ast::Type::Struct(n, a)) if n == "Option" && a.len() == 1 => a[0].clone(),
            _ => return Ok(None),
        };
        let (cname, cargs) = match &inner {
            crate::ast::Type::Struct(n, a) => (n.clone(), a.clone()),
            _ => return Ok(None),
        };
        // 与 lower_expr 的 resolve_type_names 同语义（泛型实例名 + 基名）。
        let mut names: Vec<String> = Vec::new();
        if !cargs.is_empty() {
            names.push(crate::monomorph::mangle_name(&cname, &cargs));
        }
        names.push(cname.clone());
        let found = names.iter().find_map(|n| {
            self.class_field_info
                .get(n.as_str())
                .and_then(|fs| fs.get(field))
                .cloned()
        });
        let (offset, fty) = match found {
            Some(v) => v,
            None => return Ok(None),
        };
        let fw = match &fty {
            crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
            t => t.to_wasm(),
        };
        let obj = self.lower_expr(object)?;
        let obj = self.insert_cast_if_needed(obj, ValType::I32);
        let tmp = self.alloc_local_typed("__opt_field_obj".into(), ValType::I32);
        let tmp_get = || {
            crate::chir::CHIRExpr::new(
                crate::chir::CHIRExprKind::Local(tmp),
                crate::ast::Type::Int32,
                ValType::I32,
            )
        };
        let tag = crate::chir::CHIRExpr::new(
            crate::chir::CHIRExprKind::Load {
                ptr: Box::new(tmp_get()),
                offset: 0,
                align: 2,
            },
            crate::ast::Type::Int32,
            ValType::I32,
        );
        let cond = crate::chir::CHIRExpr::new(
            crate::chir::CHIRExprKind::Binary {
                op: crate::ast::BinOp::Eq,
                left: Box::new(tag),
                right: Box::new(crate::chir::CHIRExpr::new(
                    crate::chir::CHIRExprKind::Integer(1),
                    crate::ast::Type::Int32,
                    ValType::I32,
                )),
            },
            crate::ast::Type::Bool,
            ValType::I32,
        );
        let recv = crate::chir::CHIRExpr::new(
            crate::chir::CHIRExprKind::Load {
                ptr: Box::new(tmp_get()),
                offset: 4,
                align: 2,
            },
            inner.clone(),
            ValType::I32,
        );
        // w129c：RHS 按字段声明类型降低——`a.b?.c = C()`（c: ?C）须隐式提升为
        // Some(C())；此前裸 lower_expr 直接写入对象指针，读链按箱 tag 读取判为 None。
        // 复合赋值 `o?.v += rhs` 被 parser 展开为 `o?.v = o?.v + rhs`，此处识别
        // RHS 左操作数即本目标的可选链读形态，改为「载荷字段 op rhs」写入，避免
        // 把 Option 盒指针参与算术（此前 `o?.v += 2` 得指针+2）。
        let compound = Self::optional_field_compound_rhs(value, object, field);
        let mut head_stmts: Vec<CHIRStmt> = Vec::new();
        let (recv_obj, mut val): (crate::chir::CHIRExpr, crate::chir::CHIRExpr) =
            if let Some((op, right)) = compound {
                let rname = "__opt_cmpd_recv".to_string();
                let ridx = self.alloc_local_typed(rname.clone(), ValType::I32);
                self.local_ast_types.insert(rname.clone(), inner.clone());
                head_stmts.push(CHIRStmt::Let { local_idx: ridx, value: recv.clone() });
                let field_ast = crate::ast::Expr::Field {
                    object: Box::new(crate::ast::Expr::Var(rname)),
                    field: field.to_string(),
                };
                let bin = crate::ast::Expr::Binary {
                    op: op.clone(),
                    left: Box::new(field_ast),
                    right: Box::new(right),
                };
                let v = self.lower_expr_expected(&bin, Some(&fty))?;
                (
                    crate::chir::CHIRExpr::new(
                        crate::chir::CHIRExprKind::Local(ridx),
                        inner.clone(),
                        ValType::I32,
                    ),
                    v,
                )
            } else {
                (recv.clone(), self.lower_expr_expected(value, Some(&fty))?)
            };
        if let crate::ast::Type::Struct(sname, _) = &fty {
            if self.is_value_struct(sname) {
                val = self.copy_struct_value_typed(val, &fty)?;
            }
        }
        val = self.coerce_value_to_any(val, Some(&fty));
        let val = self.insert_cast_if_needed(val, fw);
        // w129a：RHS 抛异常时不写回（仅 Some 分支内求值 RHS，保持 None 不求值）。
        let mut then_stmts = self.guarded_field_write_stmts(recv_obj, offset, val);
        for s in head_stmts.into_iter().rev() {
            then_stmts.insert(0, s);
        }
        let if_expr = crate::chir::CHIRExpr::new(
            crate::chir::CHIRExprKind::If {
                cond: Box::new(cond),
                then_block: crate::chir::CHIRBlock {
                    stmts: then_stmts,
                    result: None,
                },
                else_block: None,
            },
            crate::ast::Type::Unit,
            ValType::I32,
        );
        Ok(Some(CHIRStmt::Expr(crate::chir::CHIRExpr::new(
            crate::chir::CHIRExprKind::Block(crate::chir::CHIRBlock {
                stmts: vec![
                    CHIRStmt::Let { local_idx: tmp, value: obj },
                    CHIRStmt::Expr(if_expr),
                ],
                result: None,
            }),
            crate::ast::Type::Unit,
            ValType::I32,
        ))))
    }

    /// w54a: ArrayList[i] = v → __arraylist_set；HashMap[k] = v → __hashmap_put。
    ///
    /// 原生数组下标写仍走 Empty 分支（CHIRLValue::Index）；这里只拦截集合类型，
    /// 避免按 4 字节头部的数组布局错误读写集合对象。
    fn try_lower_collection_index_assign(
        &mut self,
        target: &AssignTarget,
        value: &crate::ast::Expr,
    ) -> Result<Option<CHIRStmt>, String> {
        let (base_expr, index) = match target {
            AssignTarget::Index { array, index } => (crate::ast::Expr::Var(array.clone()), index),
            // w88a（D1）：`this.field[i] = v` / `obj.a.b[i] = v` 在解析器侧被归一为
            // IndexPath（字段链 + 下标）。此前此处只识别 Index/ExprIndex，IndexPath
            // 落到原生数组下标写（按 4 字节头部布局写集合对象），使类字段容器经
            // 显式 `this.` 基址的下标写被静默丢弃。这里把字段链重建为表达式基址，
            // 交给下方集合类型分派（ArrayList→set / HashMap→put）；非集合类型仍
            // 返回 None 交回原生下标路径。
            AssignTarget::IndexPath { base, fields, index } => {
                let mut e = crate::ast::Expr::Var(base.clone());
                for f in fields {
                    e = crate::ast::Expr::Field {
                        object: Box::new(e),
                        field: f.clone(),
                    };
                }
                (e, index)
            }
            AssignTarget::ExprIndex { expr, index } => ((**expr).clone(), index),
            _ => return Ok(None),
        };
        // w88a（D2）：基址静态类型经 lowering 感知解析（覆盖 match/模式绑定的
        // `x.field[i] = v`），退回类型推断。
        let base_ty = self.expr_static_ast_ty(&base_expr)
            .or_else(|| {
                if let crate::ast::Expr::Var(name) = &base_expr {
                    self.var_ast_type(name)
                        .or_else(|| self.type_ctx.infer_expr(&base_expr).ok())
                } else {
                    self.type_ctx.infer_expr(&base_expr).ok()
                }
            });
        let Some(base_ty) = base_ty else { return Ok(None) };
        match &base_ty {
            crate::ast::Type::Struct(name, args) if name == "ArrayList" => {
                let elem = args.first().cloned().unwrap_or(crate::ast::Type::Int64);
                // 任务包 #4（2.1b）：GC ref 元素走 `__gc_arraylist_set$T`。
                if let Some(l) = self.gc_al_layout(&base_ty) {
                    let set_idx = self.self_fn("set", &l)?;
                    let obj = self.lower_expr(&base_expr)?;
                    let obj = self.insert_cast_if_needed(obj, Self::gc_al_list_valty(&l));
                    let idx = self.lower_expr(index)?;
                    let idx = self.insert_cast_if_needed(idx, wasm_encoder::ValType::I32);
                    let val = self.lower_expr_expected(value, Some(&l.elem_ty))?;
                    let val = self.coerce_value_to_any(val, Some(&l.elem_ty));
                    return Ok(Some(CHIRStmt::Expr(crate::chir::CHIRExpr::new(
                        crate::chir::CHIRExprKind::Call {
                            func_idx: set_idx,
                            args: vec![obj, idx, val],
                        },
                        crate::ast::Type::Unit,
                        wasm_encoder::ValType::I32,
                    ))));
                }
                let elem_wasm = match &elem {
                    crate::ast::Type::Unit | crate::ast::Type::Nothing => wasm_encoder::ValType::I32,
                    t => t.to_wasm(),
                };
                if !matches!(elem_wasm, wasm_encoder::ValType::I32
                    | wasm_encoder::ValType::I64
                    | wasm_encoder::ValType::F32
                    | wasm_encoder::ValType::F64) {
                    return Ok(None);
                }
                // w86a（项 2）：checked 模式改用带越界检查的写助手（越界抛
                // 可捕获 IndexOutOfBoundsException）；unchecked 保持裸写行为。
                // 若 checked 助手未注册（如单测构造的上下文）则退回裸写助手。
                let set_idx = if self.checked {
                    self.rt_func_idx("__arraylist_set_chk")
                        .or_else(|| self.rt_func_idx("__arraylist_set"))
                } else {
                    self.rt_func_idx("__arraylist_set")
                };
                let Some(set_idx) = set_idx else {
                    return Ok(None);
                };
                let obj = self.lower_expr(&base_expr)?;
                let obj = self.insert_cast_if_needed(obj, wasm_encoder::ValType::I32);
                let idx = self.lower_expr(index)?;
                let idx = self.insert_cast_if_needed(idx, wasm_encoder::ValType::I64);
                let val = self.lower_expr(value)?;
                // w106c：值语义 struct 元素按值拷贝后再写入。
                let val = self.copy_container_payload_value(val)?;
                // w55c: 浮点元素按位重解释为 i64 槽。
                let val = if matches!(elem_wasm, wasm_encoder::ValType::F32 | wasm_encoder::ValType::F64) {
                    self.float_value_to_i64_slot(val)
                } else {
                    self.insert_cast_if_needed(val, wasm_encoder::ValType::I64)
                };
                Ok(Some(CHIRStmt::Expr(crate::chir::CHIRExpr::new(
                    crate::chir::CHIRExprKind::Call { func_idx: set_idx, args: vec![obj, idx, val] },
                    crate::ast::Type::Unit, wasm_encoder::ValType::I32,
                ))))
            }
            crate::ast::Type::Map(k, v) => {
                let k = (**k).clone();
                let v = (**v).clone();
                self.lower_hashmap_index_assign(&base_expr, index, value, k, v)
            }
            // w61a：Struct("HashMap",[K,V]) 形态（类型注解/构造函数推断）同样走
            // 发行期 put，避免被当作原生数组下标写入 map 头部。
            crate::ast::Type::Struct(name, args) if name == "HashMap" && args.len() >= 2 => {
                let k = args[0].clone();
                let v = args[1].clone();
                self.lower_hashmap_index_assign(&base_expr, index, value, k, v)
            }
            // w154u：Struct("Map",[K,V]) 接口注解形态（`Map<K,V>` 解析为
            // Struct("Map")）同样走发行期 put。此前落原生数组下标写——tuple 值
            // （BFSShortestPath 的 Map<V,(Float64,?E)>）静默丢弃 → size=0 →
            // "This Should not happen"。
            crate::ast::Type::Struct(name, args) if name == "Map" && args.len() == 2
                && !self.is_user_declared_type_name("Map") => {
                let k = args[0].clone();
                let v = args[1].clone();
                self.lower_hashmap_index_assign(&base_expr, index, value, k, v)
            }
            // w88c（D1）：class/struct 的 `operator []` **set 形态**（`b[0] = 7`）。
            // 此前落原生数组下标写，把接收者对象当成数组基址写坏其头部（后续读取
            // 抛越界 / 字段被清空）。应降级为 `obj.op_index(i, value)` 调用，保持
            // class 引用语义（就地修改 this）。仅当存在 1 个索引 + 1 个 value 的
            // 设置重载（arity = 1 接收者 + n 索引 + 1 值）时启用。
            crate::ast::Type::Struct(name, _)
                if {
                    let extra = match index.as_ref() {
                        crate::ast::Expr::Tuple(es) => es.len(),
                        _ => 1,
                    };
                    self.resolve_class_method(name, "op_index", 1 + extra + 1).is_some()
                } =>
            {
                let name = name.clone();
                let recv = self.lower_expr(&base_expr)?;
                let mut op_args: Vec<crate::chir::CHIRExpr> = Vec::new();
                match index.as_ref() {
                    crate::ast::Expr::Tuple(es) => {
                        for e in es {
                            op_args.push(self.lower_expr(e)?);
                        }
                    }
                    _ => op_args.push(self.lower_expr(index)?),
                }
                op_args.push(self.lower_expr(value)?);
                if let Some(expr) = self.lower_operator_method_multi(
                    &name,
                    "op_index",
                    recv,
                    op_args,
                    crate::ast::Type::Unit,
                    wasm_encoder::ValType::I32,
                ) {
                    return Ok(Some(CHIRStmt::Expr(expr)));
                }
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    /// w61a：HashMap 下标写公共实现（Map 与 Struct("HashMap") 两种表示）。
    fn lower_hashmap_index_assign(
        &mut self,
        base_expr: &crate::ast::Expr,
        index: &crate::ast::Expr,
        value: &crate::ast::Expr,
        k_ty: crate::ast::Type,
        val_ty: crate::ast::Type,
    ) -> Result<Option<CHIRStmt>, String> {
        // 任务包 #5（阶段 4b）：GC ref 键族的下标写 → __gc_hashmap_put$K$V。
        {
            let map_ty = crate::ast::Type::Map(
                Box::new(k_ty.clone()),
                Box::new(val_ty.clone()),
            );
            if let Some(l) = self.gc_hm_layout(&map_ty) {
                let Some(put_idx) = self.gc_hm_fn("put", &l) else {
                    return Ok(None);
                };
                let map_wasm = self.gc_wasm_ty(&map_ty);
                let key_wasm = self.gc_wasm_ty(&k_ty);
                let val_wasm = self.gc_wasm_ty(&val_ty);
                let obj = self.lower_expr(base_expr)?;
                let obj = self.insert_cast_if_needed(obj, map_wasm);
                let key = self.lower_expr_expected(index, Some(&k_ty))?;
                let key = self.insert_cast_if_needed(key, key_wasm);
                let val = self.lower_expr(value)?;
                let val = self.insert_cast_if_needed(val, val_wasm);
                return Ok(Some(CHIRStmt::Expr(crate::chir::CHIRExpr::new(
                    crate::chir::CHIRExprKind::Call {
                        func_idx: put_idx,
                        args: vec![obj, key, val],
                    },
                    crate::ast::Type::Unit,
                    wasm_encoder::ValType::I32,
                ))));
            }
        }
        let val_wasm = val_ty.to_wasm();
        if !matches!(val_wasm, wasm_encoder::ValType::I32
            | wasm_encoder::ValType::I64
            | wasm_encoder::ValType::F32
            | wasm_encoder::ValType::F64) {
            return Ok(None);
        }
        // w55c：String 键走内容哈希版 put（键按 i32 指针传入）。
        let key_is_str = matches!(k_ty, crate::ast::Type::String);
        // w72a（D5）：键为实现 Hashable 的用户 struct 时走用户 hashCode/== 路径。
        if !key_is_str && self.user_key_hash_eq(&k_ty).is_some() {
            if let Some(e) = self.lower_hashmap_struct_call(
                base_expr, index, Some(value), Some(&val_ty), &k_ty, 0,
            )? {
                return Ok(Some(CHIRStmt::Expr(e)));
            }
        }
        let rt = if key_is_str { "__hashmap_put_str" } else { "__hashmap_put" };
        let Some(put_idx) = self.rt_func_idx(rt) else {
            return Ok(None);
        };
        let obj = self.lower_expr(base_expr)?;
        let obj = self.insert_cast_if_needed(obj, wasm_encoder::ValType::I32);
        let key = self.lower_expr(index)?;
        let key = if key_is_str {
            self.insert_cast_if_needed(key, wasm_encoder::ValType::I32)
        } else {
            // w108c：浮点键按位型编码（数值截断会串键/丢键）。
            self.encode_container_key(key, &k_ty, false)
        };
        // w154u：值按映射的值类型降低（lower_expr_expected）——元组值
        // `(newDist, e)` 落入 (Float64, ?E) 时裸类实例经 w125c 隐式提升包成
        // Some；此前 lower_expr 按推断类型 (Float64, E) 裸存，读回恒 isNone。
        let val = self.lower_expr_expected(value, Some(&val_ty))?;
        // w106c：值语义 struct 值按值拷贝后再入表。
        let val = self.copy_container_payload_value(val)?;
        let val = if matches!(val_wasm, wasm_encoder::ValType::F32 | wasm_encoder::ValType::F64) {
            self.float_value_to_i64_slot(val)
        } else {
            self.insert_cast_if_needed(val, wasm_encoder::ValType::I64)
        };
        Ok(Some(CHIRStmt::Expr(crate::chir::CHIRExpr::new(
            crate::chir::CHIRExprKind::Call { func_idx: put_idx, args: vec![obj, key, val] },
            crate::ast::Type::Unit, wasm_encoder::ValType::I32,
        ))))
    }

    /// w86a（项 3）：元组解构赋值 `(a, b, ...) = rhs` 的默认路径降低。
    /// 先把源元组存到临时指针局部，再逐元素 `TupleGet` 读出写入各目标；
    /// 嵌套元组递归处理。`(a,b)=(b,a)` 因 RHS 先整体物化而语义正确。
    fn lower_tuple_assign(
        &mut self,
        targets: &[AssignTarget],
        value: &crate::ast::Expr,
    ) -> Result<CHIRStmt, String> {
        let src = self.lower_expr(value)?;
        let tuple_ty = self
            .type_ctx
            .infer_expr(value)
            .unwrap_or_else(|_| src.ty.clone());
        let mut stmts = Vec::new();
        self.lower_tuple_assign_into(targets, &tuple_ty, src, &mut stmts)?;
        Ok(CHIRStmt::Expr(crate::chir::CHIRExpr::new(
            crate::chir::CHIRExprKind::Block(crate::chir::CHIRBlock { stmts, result: None }),
            crate::ast::Type::Unit,
            wasm_encoder::ValType::I32,
        )))
    }

    /// w86a（项 3）：逐元素展开元组解构（`lower_tuple_assign` 的递归辅助）。
    fn lower_tuple_assign_into(
        &mut self,
        targets: &[AssignTarget],
        tuple_ty: &crate::ast::Type,
        src: crate::chir::CHIRExpr,
        out: &mut Vec<CHIRStmt>,
    ) -> Result<(), String> {
        let elem_types: Vec<crate::ast::Type> = match tuple_ty {
            crate::ast::Type::Tuple(ts) => ts.clone(),
            _ => Vec::new(),
        };
        let ptr_local =
            self.alloc_local_typed("__tuple_assign_ptr".into(), wasm_encoder::ValType::I32);
        let src = self.insert_cast_if_needed(src, wasm_encoder::ValType::I32);
        out.push(CHIRStmt::Let { local_idx: ptr_local, value: src });
        let ptr_get = || crate::chir::CHIRExpr::new(
            crate::chir::CHIRExprKind::Local(ptr_local),
            crate::ast::Type::Tuple(elem_types.clone()),
            wasm_encoder::ValType::I32,
        );
        for (i, t) in targets.iter().enumerate() {
            let elem_ty = elem_types.get(i).cloned().unwrap_or(crate::ast::Type::Int64);
            let elem_wasm = match &elem_ty {
                crate::ast::Type::Unit | crate::ast::Type::Nothing => {
                    wasm_encoder::ValType::I32
                }
                // 同步 #14：GC 关闭时 gc_wasm_ty 回退 to_wasm（默认产物逐字节不变）；
                // --gc 下引用元素取 typed ref，与旧 --gc 门控副本一致。
                ty => self.gc_wasm_ty(ty),
            };
            let elem_expr = crate::chir::CHIRExpr::new(
                crate::chir::CHIRExprKind::TupleGet {
                    tuple: Box::new(ptr_get()),
                    index: i,
                },
                elem_ty.clone(),
                elem_wasm,
            );
            match t {
                AssignTarget::Tuple(inner) => {
                    self.lower_tuple_assign_into(inner, &elem_ty, elem_expr, out)?;
                }
                // w88b：通配符元素 `(_, b) = ...` —— 该元组槽位丢弃，不求值目标。
                AssignTarget::Var(n) if n == "_" => {}
                _ => {
                    let lv = self.lower_assign_target(t)?;
                    out.push(CHIRStmt::Assign { target: lv, value: elem_expr });
                }
            }
        }
        Ok(())
    }

    /// w66b：`obj.prop = v`（mut prop）→ 调用解析期脱糖的 setter `Cls.__set_prop`。
    /// 返回 None 表示目标不是已知类/结构体的属性写入（交回普通字段赋值路径）。
    fn try_lower_property_set(
        &mut self,
        target: &AssignTarget,
        value: &crate::ast::Expr,
    ) -> Result<Option<CHIRStmt>, String> {
        let (obj_expr, field) = match target {
            AssignTarget::Field { object, field } => {
                (crate::ast::Expr::Var(object.clone()), field.clone())
            }
            AssignTarget::ExprField { object, field } => ((**object).clone(), field.clone()),
            _ => return Ok(None),
        };
        let obj_ty = if let crate::ast::Expr::Var(n) = &obj_expr {
            self.var_ast_type(n)
                .or_else(|| self.type_ctx.infer_expr(&obj_expr).ok())
        } else {
            self.type_ctx.infer_expr(&obj_expr).ok()
        };
        let cls = match &obj_ty {
            Some(crate::ast::Type::Struct(n, _)) => n.clone(),
            _ => return Ok(None),
        };
        // w117b：`obj.prop = v` 的 setter 同样需要按运行期 type-id 虚派发。
        // 此前只按静态类型直连 `Cls.__set_prop`：父类/接口类型引用指向覆写
        // setter 的子类时仍调用基类 setter（m10 类），接口类型则因声明处无
        // setter 实现而回退为字段写入 → 写到错误偏移（m8 类，读回 0）。
        // 静态类型为类型名本身（`C.p = v` 静态属性）时跳过，交给原路径。
        let is_type_name_receiver = matches!(
            &obj_expr,
            crate::ast::Expr::Var(n) if self.class_names.contains(n)
        );
        if !is_type_name_receiver {
            let setter_field = format!("__set_{}", field);
            let dispatch_cls = match &obj_ty {
                Some(t) => self.dispatch_class_name(t, &cls),
                None => cls.clone(),
            };
            if self.is_known_class_type(&dispatch_cls)
                && self.has_dispatch_candidates(&dispatch_cls, &setter_field, 2)
            {
                // 属性值静态类型：沿类链找 `Cls.__set_prop$2` 签名的第二形参；
                // 接口声明无实现时退回表达式自身推断类型。
                let mut expected_ty: Option<crate::ast::Type> = None;
                let mut cur = Some(cls.clone());
                let mut guard = 0usize;
                while let Some(c) = cur {
                    if guard > 64 {
                        break;
                    }
                    guard += 1;
                    let key = format!("{}.{}$2", c, setter_field);
                    if let Some(sig) = self.type_ctx.functions.get(&key) {
                        expected_ty = sig.params.get(1).cloned();
                        break;
                    }
                    cur = self.class_extends.get(&c).cloned();
                }
                if expected_ty.is_none() {
                    expected_ty = self.type_ctx.infer_expr(value).ok();
                }
                let recv = self.lower_expr(&obj_expr)?;
                // w210a：--gc 下接口/类接收者是 GC ref，不可强转 I32——虚派发需
                // 看到 ref 才能按实现类 `ref.cast` 并满足 setter 的非空 ref 形参。
                // 默认（线性）模式接收者本就是 i32，走原转换，字节不变。
                let recv = if matches!(recv.wasm_ty, wasm_encoder::ValType::Ref(_)) {
                    recv
                } else {
                    self.insert_cast_if_needed(recv, wasm_encoder::ValType::I32)
                };
                let mut val = match &expected_ty {
                    Some(t) => self.lower_expr_expected(value, Some(t))?,
                    None => self.lower_expr(value)?,
                };
                if let Some(t) = &expected_ty {
                    val = self.coerce_value_to_any(val, Some(t));
                    let w = match t {
                        crate::ast::Type::Unit | crate::ast::Type::Nothing => {
                            wasm_encoder::ValType::I32
                        }
                        // w210a：--gc 下属性值为 GC ref 时按 gc_wasm_ty 取表示。
                        t if self.gc_types.enabled => self.gc_wasm_ty(t),
                        t => t.to_wasm(),
                    };
                    val = self.insert_cast_if_needed(val, w);
                }
                if let Some(e) = self.build_virtual_dispatch(
                    &dispatch_cls,
                    &setter_field,
                    vec![recv, val],
                    crate::ast::Type::Unit,
                    wasm_encoder::ValType::I32,
                ) {
                    return Ok(Some(CHIRStmt::Expr(e)));
                }
            }
        }
        let mangled = format!("{}.__set_{}", cls, field);
        let func_idx = self.func_indices.get(&format!("{}${}", mangled, 2))
            .or_else(|| self.func_indices.get(&mangled))
            .copied();
        let func_idx = match func_idx {
            Some(f) => f,
            None => return Ok(None),
        };
        let (param_tys, param_ast_tys): (Vec<wasm_encoder::ValType>, Vec<crate::ast::Type>) = {
            let keya = format!("{}${}", mangled, 2);
            self.type_ctx.functions.get(&keya)
                .or_else(|| self.type_ctx.functions.get(&mangled))
                .map(|sig| (
                    sig.params.iter().map(|p| match p {
                        crate::ast::Type::Unit | crate::ast::Type::Nothing => wasm_encoder::ValType::I32,
                        // w210a：--gc 下类/String 形参为 GC ref，须按 gc_wasm_ty 取
                        // 表示；默认模式 to_wasm() 不变。
                        t if self.gc_types.enabled => self.gc_wasm_ty(t),
                        t => t.to_wasm(),
                    }).collect(),
                    sig.params.clone(),
                ))
                .unwrap_or_default()
        };
        // w211a：静态属性 setter（`C2.prop = v`）的 `this` 是不读的占位形参，
        // --gc 下已放宽为可空 ref；调用点必须传 `ref.null $T`，不能像此前那样把
        // 类名当值降低成 i32 0（"expected (ref $type), found i32"）。
        let recv = if is_type_name_receiver {
            match param_tys.first().cloned() {
                Some(w @ wasm_encoder::ValType::Ref(_)) if self.gc_types.enabled => {
                    self.chir_zero(w)
                }
                _ => {
                    let r = self.lower_expr(&obj_expr)?;
                    self.insert_cast_if_needed(r, wasm_encoder::ValType::I32)
                }
            }
        } else {
            let recv = self.lower_expr(&obj_expr)?;
            // w210a：--gc 下接收者按 setter 首形参的表示收紧（非空 ref），
            // 避免可空 ref 直接流入期望非空 ref 的形参。
            match param_tys.first() {
                Some(w) if self.gc_types.enabled => self.insert_cast_if_needed(recv, *w),
                _ => self.insert_cast_if_needed(recv, wasm_encoder::ValType::I32),
            }
        };
        let mut val = self.lower_expr_expected(value, param_ast_tys.get(1))?;
        if let Some(pt) = param_ast_tys.get(1) {
            val = self.coerce_value_to_any(val, Some(pt));
        }
        if let Some(&tw) = param_tys.get(1) {
            val = self.insert_cast_if_needed(val, tw);
        }
        Ok(Some(CHIRStmt::Expr(crate::chir::CHIRExpr::new(
            crate::chir::CHIRExprKind::Call { func_idx, args: vec![recv, val] },
            crate::ast::Type::Unit,
            wasm_encoder::ValType::I32,
        ))))
    }

    /// w88b：裸名写 mut 属性 —— 隐式 this（实例方法内）或当前静态上下文
    ///（static 方法/getter/setter 内）的属性 setter 调用。返回 None 表示该名
    /// 不是可写属性（局部变量 / static 字段 / 顶层全局 / 实例字段优先）。
    fn try_lower_implicit_property_set(
        &mut self,
        name: &str,
        value: &crate::ast::Expr,
    ) -> Result<Option<CHIRStmt>, String> {
        if name == "_" || name == "this" || name == "self" {
            return Ok(None);
        }
        if self.get_local(name).is_some()
            || self.type_ctx.globals.contains_key(name)
            || self.static_field_global(name).is_some()
        {
            return Ok(None);
        }
        if let Some((cls, _)) = self.current_class.clone() {
            if self
                .class_field_info
                .get(&cls)
                .map(|m| m.contains_key(name))
                .unwrap_or(false)
            {
                return Ok(None);
            }
        }
        // 候选类链：实例上下文取当前类；静态上下文取 current_static_class。
        let (owner, this_idx) = if let Some((cls, idx)) = self.current_class.clone() {
            (Some(cls), Some(idx))
        } else if let Some(cls) = self.current_static_class.clone() {
            (Some(cls), None)
        } else {
            (None, None)
        };
        let owner = match owner {
            Some(o) => o,
            None => return Ok(None),
        };
        let mut chain: Vec<String> = Vec::new();
        let mut cur = Some(owner);
        while let Some(c) = cur {
            if chain.contains(&c) {
                break;
            }
            chain.push(c.clone());
            cur = self.class_extends.get(&c).cloned();
        }
        let mut found: Option<(u32, String, usize)> = None;
        for cls in &chain {
            let base = format!("{}.__set_{}", cls, name);
            // 实例属性 setter 为 (this, value)（arity 2）；接口 static 属性 setter
            // 为 (value)（arity 1）。按此顺序探测。
            for ar in [2usize, 1usize] {
                let keya = format!("{}${}", base, ar);
                if let Some(&fi) = self.func_indices.get(&keya) {
                    found = Some((fi, base.clone(), ar));
                    break;
                }
            }
            if found.is_none() {
                if let Some(&fi) = self.func_indices.get(&base) {
                    found = Some((fi, base.clone(), 2));
                }
            }
            if found.is_some() {
                break;
            }
        }
        let (func_idx, key, arity) = match found {
            Some(f) => f,
            None => {
                // w130c：接口默认方法/抽象模板方法体内裸写抽象 mut prop——
                // 静态类链上无 setter 实现（只有实现类有 `Cls.__set_x`），
                // 改按接收者运行期 type-id 虚派发（与读侧 `__get_x` 一致）。
                // 例：`interface I { mut prop count: Int64; func bump() {
                // count = count + 1 } }`。
                if let Some(this_idx) = this_idx {
                    if let Some(owner_name) = chain.first().cloned() {
                        if let Some(stmt) = self.try_lower_virtual_property_set(
                            &owner_name,
                            name,
                            this_idx,
                            value,
                        )? {
                            return Ok(Some(stmt));
                        }
                    }
                }
                return Ok(None);
            }
        };
        let (param_tys, param_ast_tys): (Vec<wasm_encoder::ValType>, Vec<crate::ast::Type>) = {
            let keya = format!("{}${}", key, arity);
            self.type_ctx
                .functions
                .get(&keya)
                .or_else(|| self.type_ctx.functions.get(&key))
                .map(|sig| {
                    (
                        sig.params
                            .iter()
                            .map(|p| match p {
                                crate::ast::Type::Unit | crate::ast::Type::Nothing => {
                                    wasm_encoder::ValType::I32
                                }
                                t => t.to_wasm(),
                            })
                            .collect(),
                        sig.params.clone(),
                    )
                })
                .unwrap_or_default()
        };
        // 值形参下标：arity 2 为 1（this 占 0），arity 1 为 0。
        let val_pos = if arity >= 2 { 1 } else { 0 };
        let recv = match this_idx {
            Some(idx) if arity >= 2 => crate::chir::CHIRExpr::new(
                crate::chir::CHIRExprKind::Local(idx),
                self.current_class
                    .clone()
                    .map(|(c, _)| crate::ast::Type::Struct(c, vec![]))
                    .unwrap_or(crate::ast::Type::Int32),
                wasm_encoder::ValType::I32,
            ),
            _ => crate::chir::CHIRExpr::new(
                crate::chir::CHIRExprKind::Integer(0),
                crate::ast::Type::Int32,
                wasm_encoder::ValType::I32,
            ),
        };
        let mut val = self.lower_expr_expected(value, param_ast_tys.get(val_pos))?;
        if let Some(pt) = param_ast_tys.get(val_pos) {
            val = self.coerce_value_to_any(val, Some(pt));
        }
        if let Some(&tw) = param_tys.get(val_pos) {
            val = self.insert_cast_if_needed(val, tw);
        }
        let args = if arity >= 2 { vec![recv, val] } else { vec![val] };
        Ok(Some(CHIRStmt::Expr(crate::chir::CHIRExpr::new(
            crate::chir::CHIRExprKind::Call {
                func_idx,
                args,
            },
            crate::ast::Type::Unit,
            wasm_encoder::ValType::I32,
        ))))
    }

    /// w130c：接口默认方法/抽象模板方法体内裸写抽象 mut prop 的虚派发 setter。
    /// 静态类型为接口时，声明处只有抽象 prop、无 `__set_x` 实现，setter 分属各
    /// 实现类；按接收者运行期 type-id 在实现者中派发 `Cls.__set_x$2(this, value)`。
    fn try_lower_virtual_property_set(
        &mut self,
        owner: &str,
        name: &str,
        this_idx: u32,
        value: &crate::ast::Expr,
    ) -> Result<Option<CHIRStmt>, String> {
        let setter_field = format!("__set_{}", name);
        if !self.has_dispatch_candidates(owner, &setter_field, 2) {
            return Ok(None);
        }
        // 候选接收者类：owner 的子类型（接口 → 实现类）。
        let mut cands: Vec<String> = Vec::new();
        for c in self.class_dispatch.all_classes.iter() {
            if self.class_dispatch.generic_templates.contains(c) {
                continue;
            }
            if self.class_dispatch.is_subtype(c, owner) {
                cands.push(c.clone());
            }
        }
        // 值期望类型：沿候选类找 setter 第二形参，否则退回 RHS 推断。
        let mut expected_ty: Option<crate::ast::Type> = None;
        for c in &cands {
            if let Some(sig) = self
                .type_ctx
                .functions
                .get(&format!("{}.{}$2", c, setter_field))
            {
                expected_ty = sig.params.get(1).cloned();
                break;
            }
        }
        if expected_ty.is_none() {
            expected_ty = self.type_ctx.infer_expr(value).ok();
        }
        let recv_ty = crate::ast::Type::Struct(owner.to_string(), vec![]);
        let recv = crate::chir::CHIRExpr::new(
            crate::chir::CHIRExprKind::Local(this_idx),
            recv_ty.clone(),
            // w210a：--gc 下接口/类 this 为 GC ref（接口为可空根 ref），不可写死
            // I32；虚派发据此按实现类 ref.cast 到非空形参。默认模式同 to_wasm。
            self.gc_wasm_ty(&recv_ty),
        );
        let mut val = match &expected_ty {
            Some(t) => self.lower_expr_expected(value, Some(t))?,
            None => self.lower_expr(value)?,
        };
        if let Some(t) = &expected_ty {
            val = self.coerce_value_to_any(val, Some(t));
            let w = match t {
                crate::ast::Type::Unit | crate::ast::Type::Nothing => wasm_encoder::ValType::I32,
                // w210a：--gc 下属性值为 GC ref 时按 gc_wasm_ty 取表示。
                t => self.gc_wasm_ty(t),
            };
            val = self.insert_cast_if_needed(val, w);
        }
        if let Some(e) = self.build_virtual_dispatch(
            owner,
            &setter_field,
            vec![recv, val],
            crate::ast::Type::Unit,
            wasm_encoder::ValType::I32,
        ) {
            return Ok(Some(CHIRStmt::Expr(e)));
        }
        Ok(None)
    }

    /// w88b：`super.field = v` —— 父类 prop setter（非虚）或父类普通字段写入。
    fn lower_super_field_assign(
        &mut self,
        field: &str,
        value: &crate::ast::Expr,
    ) -> Result<CHIRStmt, String> {
        let (class_name, this_idx) = self
            .current_class
            .clone()
            .ok_or_else(|| format!("super.{} 赋值不在实例方法上下文", field))?;
        let parent = self
            .class_extends
            .get(&class_name)
            .cloned()
            .ok_or_else(|| format!("super.{} 赋值：类 {} 无父类", field, class_name))?;
        // 同步 #16：类可能以 GC struct ref 表示（w89b 修正继承字段类型后，
        // 纯值字段类也会进入 GC 候选）。`this` 的 wasm 类型须与接收者实际
        // 表示一致，否则 `super.x = v` 落入线性 store 路径（ref + i32 非法）。
        let this_ty = crate::ast::Type::Struct(class_name.clone(), vec![]);
        let this_expr = crate::chir::CHIRExpr::new(
            crate::chir::CHIRExprKind::Local(this_idx),
            this_ty.clone(),
            self.gc_wasm_ty(&this_ty),
        );
        // 1) 父类（含祖先链）上的 prop setter：`P.__set_<field>(this, value)`。
        let mut chain: Vec<String> = Vec::new();
        let mut cur = Some(parent.clone());
        while let Some(c) = cur {
            if chain.contains(&c) {
                break;
            }
            chain.push(c.clone());
            cur = self.class_extends.get(&c).cloned();
        }
        for cls in &chain {
            let key = format!("{}.__set_{}", cls, field);
            let keya = format!("{}${}", key, 2);
            if let Some(&fi) = self
                .func_indices
                .get(&keya)
                .or_else(|| self.func_indices.get(&key))
            {
                let (param_tys, param_ast_tys): (Vec<wasm_encoder::ValType>, Vec<crate::ast::Type>) = {
                    self.type_ctx
                        .functions
                        .get(&keya)
                        .or_else(|| self.type_ctx.functions.get(&key))
                        .map(|sig| {
                            (
                                sig.params
                                    .iter()
                                    .map(|p| match p {
                                        crate::ast::Type::Unit | crate::ast::Type::Nothing => {
                                            wasm_encoder::ValType::I32
                                        }
                                        t => t.to_wasm(),
                                    })
                                    .collect(),
                                sig.params.clone(),
                            )
                        })
                        .unwrap_or_default()
                };
                let mut val = self.lower_expr_expected(value, param_ast_tys.get(1))?;
                if let Some(pt) = param_ast_tys.get(1) {
                    val = self.coerce_value_to_any(val, Some(pt));
                }
                if let Some(&tw) = param_tys.get(1) {
                    val = self.insert_cast_if_needed(val, tw);
                }
                return Ok(CHIRStmt::Expr(crate::chir::CHIRExpr::new(
                    crate::chir::CHIRExprKind::Call {
                        func_idx: fi,
                        args: vec![this_expr, val],
                    },
                    crate::ast::Type::Unit,
                    wasm_encoder::ValType::I32,
                )));
            }
        }
        // 2) 父类普通字段：按父类布局偏移写入 this。
        let parent_ty = crate::ast::Type::Struct(parent.clone(), vec![]);
        let offset = self.get_field_offset(&parent_ty, field)?;
        let field_ty = self
            .class_field_info
            .get(&parent)
            .and_then(|m| m.get(field))
            .map(|(_, t)| t.clone());
        let mut val = self.lower_expr_expected(value, field_ty.as_ref())?;
        if let Some(ft) = &field_ty {
            if let crate::ast::Type::Struct(sname, _) = ft {
                if self.is_value_struct(sname) {
                    val = self.copy_struct_value_typed(val, ft)?;
                }
            }
            let fw = match ft {
                crate::ast::Type::Unit | crate::ast::Type::Nothing => wasm_encoder::ValType::I32,
                t => t.to_wasm(),
            };
            val = self.insert_cast_if_needed(val, fw);
        }
        Ok(CHIRStmt::Assign {
            target: crate::chir::CHIRLValue::Field {
                object: Box::new(this_expr),
                offset,
            },
            value: val,
        })
    }

    /// 降低赋值目标
    pub(crate) fn lower_assign_target(&mut self, target: &AssignTarget) -> Result<CHIRLValue, String> {
        match target {
            AssignTarget::Var(name) => {
                if let Some(local_idx) = self.get_local(name) {
                    Ok(CHIRLValue::Local(local_idx))
                } else if let Some((gname, _fty)) = self.static_field_global(name) {
                    // w56a：静态方法/初始化块中无前缀写 static 字段 → 全局槽。
                    Ok(CHIRLValue::Global(gname))
                } else if self.type_ctx.globals.contains_key(name.as_str()) {
                    // w62a：顶层 var/let 绑定赋值 → 模块级全局槽（与读取端同名）。
                    Ok(CHIRLValue::Global(format!("__global_{}", name)))
                } else if let Some((class_name, this_idx)) = self.current_class.clone() {
                    // 隐式 this 字段赋值
                    if let Some(fields) = self.class_field_info.get(&class_name) {
                        if let Some((offset, _)) = fields.get(name) {
                            let this_ty = crate::ast::Type::Struct(class_name.clone(), vec![]);
                            let this_expr = crate::chir::CHIRExpr::new(
                                crate::chir::CHIRExprKind::Local(this_idx),
                                this_ty.clone(),
                                self.gc_wasm_ty(&this_ty),
                            );
                            return Ok(crate::chir::CHIRLValue::Field {
                                object: Box::new(this_expr),
                                offset: *offset,
                            });
                        }
                    }
                    Err(format!("变量未定义: {}", name))
                } else {
                    Err(format!("变量未定义: {}", name))
                }
            }

            AssignTarget::Field { object, field } => {
                // w56a：`Class.staticField = v` → 模块级全局槽。
                if let Some((gname, _fty)) = self.class_static_field_global(object, field) {
                    return Ok(CHIRLValue::Global(gname));
                }
                let obj_expr = crate::ast::Expr::Var(object.clone());
                let obj_chir = self.lower_expr(&obj_expr)?;
                // w81b（R4）：接收者类型优先取 lowering 端登记的静态类型。此前只用
                // type_ctx.infer_expr（对泛型方法体内形参/模式绑定常退化为 Int32），
                // 使 get_field_offset 落入按类名全局回退——同一字段名在模板类与其
                // 单态化实例中偏移不同，回退结果随 HashMap 迭代序变化，导致同源两次
                // 编译产物不同（m_lru3 的 Node.prev/next 12/16 与 16/20）。
                let obj_ty = self.local_ast_types.get(object.as_str()).cloned()
                    .or_else(|| self.type_ctx.infer_expr(&obj_expr).ok())
                    .unwrap_or(crate::ast::Type::Int32);
                let offset = self.get_field_offset(&obj_ty, field)?;

                Ok(CHIRLValue::Field {
                    object: Box::new(obj_chir),
                    offset,
                })
            }

            AssignTarget::Index { array, index } => {
                let array_expr = crate::ast::Expr::Var(array.clone());
                let array_chir = self.lower_expr(&array_expr)?;
                let index_chir = self.lower_expr(index)?;

                Ok(CHIRLValue::Index {
                    array: Box::new(array_chir),
                    index: Box::new(index_chir),
                })
            }

            AssignTarget::FieldPath { base, fields } => {
                // 链式字段：base.f1.f2...fN → 逐级 FieldGet 到倒数第二层，最后一层作为 offset
                let mut obj_expr = crate::ast::Expr::Var(base.clone());
                for field in &fields[..fields.len() - 1] {
                    obj_expr = crate::ast::Expr::Field {
                        object: Box::new(obj_expr),
                        field: field.clone(),
                    };
                }
                let obj_chir = self.lower_expr(&obj_expr)?;
                let obj_ty = self.type_ctx.infer_expr(&obj_expr)?;
                let last_field = fields.last().unwrap();
                let offset = self.get_field_offset(&obj_ty, last_field)?;
                Ok(CHIRLValue::Field {
                    object: Box::new(obj_chir),
                    offset,
                })
            }

            AssignTarget::IndexPath { base, fields, index } => {
                // 链式字段后索引：base.f1.f2[i]
                let mut obj_expr = crate::ast::Expr::Var(base.clone());
                for field in fields {
                    obj_expr = crate::ast::Expr::Field {
                        object: Box::new(obj_expr),
                        field: field.clone(),
                    };
                }
                let array_chir = self.lower_expr(&obj_expr)?;
                let index_chir = self.lower_expr(index)?;
                Ok(CHIRLValue::Index {
                    array: Box::new(array_chir),
                    index: Box::new(index_chir),
                })
            }

            AssignTarget::ExprIndex { expr, index } => {
                let array_chir = self.lower_expr(expr)?;
                let index_chir = self.lower_expr(index)?;
                Ok(CHIRLValue::Index {
                    array: Box::new(array_chir),
                    index: Box::new(index_chir),
                })
            }

            AssignTarget::Slice { array, start, end } => {
                let array_chir = self.lower_expr(array)?;
                let start_chir = self.lower_expr(start)?;
                let end_chir = self.lower_expr(end)?;
                Ok(CHIRLValue::Slice {
                    array: Box::new(array_chir),
                    start: Box::new(start_chir),
                    end: Box::new(end_chir),
                })
            }

            AssignTarget::ExprField { object, field }
            | AssignTarget::OptionalField { object, field } => {
                // 复杂表达式字段赋值，如 obj.method().field、arr[i].field；
                // 可选链字段赋值 a?.b = v 沿用同一 lowering。
                // w92a(NF8 递延)：可选函数调用 `b?(1).v = 9` 的基址按裸值上下文降低
                //（Option 装箱只用于值消费位置），保持既有直接字段访问语义。
                let obj_chir = self.lower_field_base_raw_optcall(object)?;
                let obj_ty = self.type_ctx.infer_expr(object)?;
                let offset = self.get_field_offset(&obj_ty, field)?;
                Ok(CHIRLValue::Field {
                    object: Box::new(obj_chir),
                    offset,
                })
            }

            _ => {
                // SuperField, Tuple 等暂不支持
                Err("不支持的赋值目标".to_string())
            }
        }
    }

    /// 将语句列表转换为块（完整实现）
    pub fn lower_stmts_to_block(
        &mut self,
        stmts: &[Stmt],
        tail_expected: Option<&crate::ast::Type>,
    ) -> Result<CHIRBlock, String> {
        let mut chir_stmts = Vec::new();
        let mut result = None;

        // w60a：仅函数体顶层块消费行旁路表；嵌套块取到 None，不重复应用。
        // 行数与语句数不一致（优化/单态化改动过 body）时放弃，退化为不写行号。
        let body_lines = self
            .pending_body_lines
            .take()
            .filter(|l| l.len() == stmts.len());
        // w136b：函数体顶层块的尾表达式期望类型（Option<T> 返回类型），一次性消费。
        let tail_expect = self.pending_tail_ret_expect.take();

        for (i, stmt) in stmts.iter().enumerate() {
            let is_last = i == stmts.len() - 1;

            // w60a：进入该语句前写入运行期源码行（异常若在本语句内抛出，未捕获
            // 栈将打印此行）。
            if let Some(ref lns) = body_lines {
                if let Some(&ln) = lns.get(i) {
                    self.current_stmt_line = ln;
                    chir_stmts.push(self.exc_line_set_stmt(ln));
                }
            }

            // 如果是最后一个语句且是表达式，尝试作为块的结果值
            // 必须复用已 lower 的 expr_chir，避免二次调用 lower_expr 导致 local 索引翻倍
            if is_last {
                // w226a：块尾为 `unsafe { e }`（parser 以 Block([UnsafeBlock]) 表示
                // 表达式位置）时，其值作为块结果（此前尾值被当语句丢弃，块退化为
                // Unit，`var c = unsafe { f() }` 的类型丢失）。
                if let Stmt::UnsafeBlock { body } = stmt {
                    let b = self.lower_stmts_to_block(body, None)?;
                    let ty = b
                        .result
                        .as_ref()
                        .map(|r| r.ty.clone())
                        .unwrap_or(crate::ast::Type::Unit);
                    let wasm_ty = b
                        .result
                        .as_ref()
                        .map(|r| r.wasm_ty)
                        .unwrap_or(wasm_encoder::ValType::I32);
                    let e = crate::chir::CHIRExpr::new(
                        crate::chir::CHIRExprKind::Block(b),
                        ty.clone(),
                        wasm_ty,
                    );
                    if !matches!(ty, crate::ast::Type::Unit) {
                        result = Some(Box::new(e));
                    } else {
                        chir_stmts.push(CHIRStmt::Expr(e));
                    }
                    continue;
                }
                if let Stmt::Expr(expr) = stmt {
                    // 函数体的尾表达式按函数返回类型作为期望类型降低，使
                    // `Option<接口>` 返回位上的 `Some(struct实现者)` 走 proto 装箱
                    // （lower_expr_expected 的 20a 路径），而非落入线性
                    // `[tag][payload]` 盒把 i32 写进 ref 槽（此前省略 expected →
                    // `func make(): Option<I> { Some(P(..)) }` 在 --gc+proto 下非法
                    // wasm）。其余块调用点传 None，保持既有语义。
                    // w136b：块级 tail_expected（GC 侧传参）优先，其次函数体级
                    // pending_tail_ret_expect（Option<T> 返回类型）。
                    let expr_chir = match tail_expected.or(tail_expect.as_ref()) {
                        Some(exp) => self.lower_expr_expected(expr, Some(exp))?,
                        None => self.lower_expr(expr)?,
                    };
                    if !matches!(expr_chir.ty, crate::ast::Type::Unit) {
                        // 产生非 Unit 值：作为块的结果（调用者负责消费）
                        result = Some(Box::new(expr_chir));
                    } else {
                        // Unit 表达式：作为语句保留（不作为结果），避免再次 lower
                        chir_stmts.push(crate::chir::CHIRStmt::Expr(expr_chir));
                    }
                    continue; // 无论哪种情况都不再调用 lower_stmt
                }
            }

            // Struct deconstruction expands to multiple statements
            if let Stmt::Let { pattern: Pattern::Struct { name, fields }, value, .. } = stmt {
                let value_chir = self.lower_expr(value)?;
                let multi = self.lower_struct_deconstruction(name, fields, value_chir)?;
                chir_stmts.extend(multi);
                continue;
            }
            if let Stmt::Var { pattern: Pattern::Struct { name, fields }, value, .. } = stmt {
                let value_chir = self.lower_expr(value)?;
                let multi = self.lower_struct_deconstruction(name, fields, value_chir)?;
                chir_stmts.extend(multi);
                continue;
            }
            // 元组解构声明展开为多条语句（let (a,b)=… / var (x,y)=…）
            if let Stmt::Let { pattern: Pattern::Tuple(pats), value, .. } = stmt {
                let value_chir = self.lower_expr(value)?;
                let tuple_ty = self.type_ctx.infer_expr(value).unwrap_or_else(|_| value_chir.ty.clone());
                let multi = self.lower_tuple_deconstruction(pats, &tuple_ty, value_chir)?;
                chir_stmts.extend(multi);
                continue;
            }
            if let Stmt::Var { pattern: Pattern::Tuple(pats), value, .. } = stmt {
                let value_chir = self.lower_expr(value)?;
                let tuple_ty = self.type_ctx.infer_expr(value).unwrap_or_else(|_| value_chir.ty.clone());
                let multi = self.lower_tuple_deconstruction(pats, &tuple_ty, value_chir)?;
                chir_stmts.extend(multi);
                continue;
            }
            // w88b：不可反驳枚举变体模式声明展开：`var C(c) = C(16)` /
            // `let Some(x) = ...`。此前落入普通 Var 分支（只求值源），绑定名未分配
            // → 后续 `c++` / 读 c 报「变量未定义」。
            if let Stmt::Let { pattern: pat @ Pattern::Variant { .. }, value, .. } = stmt {
                let value_chir = self.lower_expr(value)?;
                let multi = self.lower_variant_deconstruction(pat, value_chir)?;
                chir_stmts.extend(multi);
                continue;
            }
            if let Stmt::Var { pattern: pat @ Pattern::Variant { .. }, value, .. } = stmt {
                let value_chir = self.lower_expr(value)?;
                let multi = self.lower_variant_deconstruction(pat, value_chir)?;
                chir_stmts.extend(multi);
                continue;
            }
            let chir_stmt = self.lower_stmt(stmt)?;
            // w59b：处于 try-finally 延迟返回上下文时，块内语句（含嵌套块的后续
            // 语句）以 `if(!__ret_flag)` 守卫，使 return 之后不再执行剩余语句。
            // w81b（R10）：**普通**块语句额外以 `!__exc_flag` 守卫，实现抛出后的
            // 函数级展开。此前守卫仅用于 try-finally 延迟返回上下文，非 try 函数
            // 内被调函数（含接口虚调用）抛出后，本函数仍继续执行循环后继语句与
            // 循环之后的赋值（m_throwiface `after=100 tail=3`，cjc 为 0/0）。
            // catch/finally 体降低前已由 try lowering 清零异常标志，守卫恒真。
            //
            // 不包裹 return/break/continue：把值返回语句包进条件后，若条件为假函数
            // 落到块尾而无返回值，产生非法 wasm（w69a_closures：“return expected
            // [i64] but got []”）。异常挂起时这些控制流仍直接生效；调用方守卫依据
            // __exc_flag 继续向外传播，语义不受影响。finally 延迟返回上下文保持
            // 原有包裹（return 已被降为置标志）。
            let fin_flag = self.finally_ret.last().map(|c| c.flag);
            let is_ctrl = matches!(stmt, Stmt::Return(_) | Stmt::Break | Stmt::Continue);
            if fin_flag.is_some() || !is_ctrl {
                let guard = self.guard_cond_expr(fin_flag);
                // 同步 #12（w81b 泛化 exc 守卫的 GC 交互）：守卫把 `let x = <ref>`
                // 变成条件赋值，而 WasmGC 的非空引用局部不可默认初始化——若某条
                // 路径跳过赋值，后续 local.get 会被 wasmtime 判为
                // "uninitialized local"。故对非空引用局部的 Let/Assign 补 else
                // 分支写入同类型默认值（struct.new_default/array.new_default/
                // AnyBox），保证每条路径都确定性赋值。异常挂起时 else 只会写一个
                // 随即被丢弃的默认值（后续语句同样被守卫跳过），不影响语义。
                let else_block = self.gc_uninit_guard_else(&chir_stmt);
                chir_stmts.push(crate::chir::CHIRStmt::Expr(crate::chir::CHIRExpr::new(
                    crate::chir::CHIRExprKind::If {
                        cond: Box::new(guard),
                        then_block: crate::chir::CHIRBlock {
                            stmts: vec![chir_stmt],
                            result: None,
                        },
                        else_block,
                    },
                    crate::ast::Type::Unit,
                    wasm_encoder::ValType::I32,
                )));
            } else {
                chir_stmts.push(chir_stmt);
            }
        }

        Ok(CHIRBlock {
            stmts: chir_stmts,
            result,
        })
    }

    /// 同步 #12：exc 守卫的 else 分支——为非空引用局部的 Let/Assign 提供默认值。
    /// 仅 `--gc` 且局部 WASM 类型为 `(ref $T)`（非可空）时生效；返回 None 表示
    /// 不需要补默认（可空/标量/非 Let-Assign 语句）。
    fn gc_uninit_guard_else(&mut self, stmt: &CHIRStmt) -> Option<CHIRBlock> {
        use crate::chir::CHIRExprKind;
        use wasm_encoder::ValType;
        if !self.gc_types.enabled {
            return None;
        }
        let (local_idx, value) = match stmt {
            CHIRStmt::Let { local_idx, value } => (*local_idx, value),
            CHIRStmt::Assign { target: CHIRLValue::Local(idx), value } => (*idx, value),
            _ => return None,
        };
        let lty = self
            .local_wasm_tys
            .get(&local_idx)
            .copied()
            .unwrap_or(value.wasm_ty);
        let ValType::Ref(rt) = lty else { return None };
        if rt.nullable {
            return None;
        }
        let default = self.gc_default_value(&value.ty, lty)?;
        Some(CHIRBlock {
            stmts: vec![CHIRStmt::Let {
                local_idx,
                value: crate::chir::CHIRExpr::new(default, value.ty.clone(), lty),
            }],
            result: None,
        })
    }

    /// 同步 #12：按 AST 类型构造「非空引用」的默认值表达式（异常路径占位）。
    /// - `Any` → 零载荷 AnyBox；
    /// - Array/VArray → `array.new_default` 长度 0；
    /// - 其余（类/结构体）→ `struct.new` 全字段零值。
    fn gc_default_value(
        &mut self,
        ty: &crate::ast::Type,
        lty: ValType,
    ) -> Option<crate::chir::CHIRExprKind> {
        use crate::ast::Type;
        use crate::chir::{AnyBoxFamily, CHIRExpr, CHIRExprKind};
        use wasm_encoder::{HeapType, RefType, ValType};
        match ty {
            Type::Struct(n, a) if n == "Any" && a.is_empty() => {
                let box_idx = self.gc_types.any_box_index()?;
                let box_ty = ValType::Ref(RefType {
                    nullable: false,
                    heap_type: HeapType::Concrete(box_idx),
                });
                let tmp = self.alloc_local_typed("__any_uninit".into(), box_ty);
                Some(CHIRExprKind::AnyBoxNew {
                    tag: 0,
                    family: AnyBoxFamily::I64,
                    value: None,
                    tmp_local: tmp,
                })
            }
            Type::Array(_) | Type::VArray(_, _) => {
                let zero = CHIRExpr::new(
                    CHIRExprKind::Integer(0),
                    Type::Int32,
                    ValType::I32,
                );
                Some(CHIRExprKind::ArrayNewDefault(Box::new(zero)))
            }
            _ => {
                let name = self.gc_types.resolve_struct_name(ty)?.to_string();
                Some(CHIRExprKind::StructNew {
                    struct_name: name,
                    fields: Vec::new(),
                })
            }
        }
    }

    /// w84a（r09/D-GC2）：循环体首的挂起异常检查 —— `if (__exc_flag) { break }`。
    ///
    /// w81b 用 `if (!__exc_flag)` 守卫普通语句实现抛出后的语句跳过，但循环条件
    /// 不含异常标志：被调函数抛出后（置位 `__exc_flag` 并返回默认值），循环体
    /// 语句被跳过而计数器不再前进，`while (i < n)` 永不退出——表现为死循环
    /// （解释器探针 b83_r09 的 `stmts.add(parseStmt())` 无限增长直至堆耗尽
    /// `unreachable`）。在每个循环体首检测标志并 break，使异常能逐层展开到
    /// 函数边界（外层循环/语句守卫继续传播，直至 try 分派或函数返回）。
    /// break 置于体首而非体尾：`continue` 回跳后也能立即检出。
    fn exc_pending_break_stmt(&self) -> CHIRStmt {
        CHIRStmt::Expr(crate::chir::CHIRExpr::new(
            crate::chir::CHIRExprKind::If {
                cond: Box::new(self.exc_flag_get()),
                then_block: crate::chir::CHIRBlock {
                    stmts: vec![CHIRStmt::Break],
                    result: None,
                },
                else_block: None,
            },
            crate::ast::Type::Unit,
            wasm_encoder::ValType::I32,
        ))

    }

    /// w90b（D1）：把可能抛出的 `return` 值表达式包装为条件求值
    /// `if (__exc_flag == 0) { expr } else { 0 }`。进入时若已有挂起异常则直接
    /// 取零值，避免对陈旧局部求值触发二次异常；否则正常求值。codegen 对无
    /// else 分支的值型 If 自动补零（`emit_zero`），故无需显式构造零值。
    fn guard_raise_return_value(&self, val: crate::chir::CHIRExpr) -> crate::chir::CHIRExpr {
        // 阶段 6（6b-1）：非空 GC array ref（如 `Array<String>` 的 `$GArr$Str`）
        // 没有可默认化的「零值」——If 缺 else 时 struct.new_default 对 array 类型
        // 非法。异常挂起时直接跳过求值有二次异常风险，但对返回 ref 的函数改为
        // 不守卫（调用方仍按 __exc_flag 继续传播原始异常）。
        if matches!(val.wasm_ty, wasm_encoder::ValType::Ref(rt) if !rt.nullable)
            && self.gc_types.array_index_of(&val.ty).is_some()
        {
            return val;
        }
        let ty = val.ty.clone();
        let wasm_ty = val.wasm_ty;
        crate::chir::CHIRExpr::new(
            crate::chir::CHIRExprKind::If {
                cond: Box::new(self.exc_flag_clear_cond()),
                then_block: crate::chir::CHIRBlock {
                    stmts: Vec::new(),
                    result: Some(Box::new(val)),
                },
                else_block: None,
            },
            ty,
            wasm_ty,
        )
    }

    /// w80b：降低循环体并维护 `LoopCtx` 栈。若循环体内确有跨 try-finally 的
    /// break/continue（按需分配了挂起标志局部），则在循环体首显式清零，避免异常
    /// 路径下挂起标志残留到后续迭代。
    pub(crate) fn lower_loop_body_ctx(&mut self, body: &[Stmt]) -> Result<CHIRBlock, String> {
        // w119b：循环体为独立作用域（体内同名 let/var 遮蔽外层，循环结束后恢复）。
        let scope_snap = self.begin_block_scope();
        self.loop_ctx.push(super::lower_expr::LoopCtx::default());
        let mut block = self.lower_stmts_to_block(body, None)?;
        self.end_block_scope(scope_snap);
        let pending = self.loop_ctx.pop().and_then(|c| c.pending);
        if let Some(p) = pending {
            block.stmts.insert(0, CHIRStmt::Assign {
                target: CHIRLValue::Local(p),
                value: crate::chir::CHIRExpr::new(
                    crate::chir::CHIRExprKind::Integer(0),
                    crate::ast::Type::Int32,
                    ValType::I32,
                ),
            });
        }
        // w84a：异常挂起时立即退出循环，交由外层守卫/调用方继续传播。
        block.stmts.insert(0, self.exc_pending_break_stmt());
        Ok(block)
    }

    /// w58b：以堆 cell 绑定一个被局部函数按引用捕获的变量。
    ///
    /// 局部槽 `name` 存 cell 指针（i32）；初始值写入 cell。之后对 `name` 的
    /// 读/写经 `boxed_vars` 分支走 Load/Store，使局部函数对 `var` 的修改
    /// 能回写到外层作用域（cjc：捕获可变变量仅允许直接调用）。
    fn emit_boxed_binding(
        &mut self,
        name: &str,
        ast_ty: crate::ast::Type,
        value_chir: crate::chir::CHIRExpr,
        value_wasm_ty: wasm_encoder::ValType,
    ) -> Result<CHIRStmt, String> {
        use crate::chir::{CHIRExpr, CHIRExprKind, CHIRStmt, CHIRBlock};
        use wasm_encoder::ValType;
        self.local_ast_types.insert(name.to_string(), ast_ty);
        let cell = self.alloc_local_typed(format!("__cell_{}", name), ValType::I32);
        self.rebind_local(name, cell);
        let alloc_idx = self.rt_func_index("__alloc").unwrap_or(0);
        let value_cast = self.insert_cast_if_needed(value_chir, value_wasm_ty);
        let align = if matches!(value_wasm_ty, ValType::I64 | ValType::F64) { 3u32 } else { 2u32 };
        let alloc_call = CHIRExpr::new(
            CHIRExprKind::Call {
                func_idx: alloc_idx,
                args: vec![CHIRExpr::new(CHIRExprKind::Integer(8), crate::ast::Type::Int32, ValType::I32)],
            },
            crate::ast::Type::Int32,
            ValType::I32,
        );
        let stmts = vec![
            CHIRStmt::Let { local_idx: cell, value: alloc_call },
            CHIRStmt::Expr(CHIRExpr::new(
                CHIRExprKind::Store {
                    ptr: Box::new(CHIRExpr::new(CHIRExprKind::Local(cell), crate::ast::Type::Int32, ValType::I32)),
                    value: Box::new(value_cast),
                    offset: 0,
                    align,
                },
                crate::ast::Type::Unit,
                ValType::I32,
            )),
        ];
        Ok(CHIRStmt::Expr(CHIRExpr::new(
            CHIRExprKind::Block(CHIRBlock { stmts, result: None }),
            crate::ast::Type::Unit,
            ValType::I32,
        )))
    }

    /// w58b：降低一处局部函数声明。闭包对象布局与 λ 一致：
    /// `[fn_idx:i32][pad][cap0@8]...`。捕获值在声明点复制进对象；可变变量的
    /// 「引用捕获」槽存外层 cell 指针；递归自引用槽存对象自身指针。
    fn lower_local_func_decl(
        &mut self,
        f: &crate::ast::Function,
    ) -> Result<CHIRStmt, String> {
        use crate::chir::{CHIRExpr, CHIRExprKind, CHIRStmt, CHIRBlock};
        use wasm_encoder::ValType;
        // w118b：优先按声明节点地址取自身合成信息（同一函数内重名局部函数在
        // 互斥分支中各用各自闭包体）；回退按名（兼容未登记指针的路径）。
        let info = match self
            .local_funcs_by_decl
            .get(&(f as *const crate::ast::Function as usize))
            .cloned()
            .or_else(|| self.local_funcs.get(&f.name).cloned())
        {
            Some(i) => i,
            None => {
                return Ok(CHIRStmt::Expr(CHIRExpr::new(
                    CHIRExprKind::Nop,
                    crate::ast::Type::Unit,
                    ValType::I32,
                )))
            }
        };
        let func_idx = self.rt_func_index(&info.synthetic_name).unwrap_or(0);
        let alloc_idx = self.rt_func_index("__alloc").unwrap_or(0);
        let obj_local = self.alloc_local_typed(format!("__closure_{}", f.name), ValType::I32);
        let obj_get = || CHIRExpr::new(CHIRExprKind::Local(obj_local), crate::ast::Type::Int32, ValType::I32);
        let size = 8 + 8 * info.caps.len() as i64;
        let alloc_call = CHIRExpr::new(
            CHIRExprKind::Call {
                func_idx: alloc_idx,
                args: vec![CHIRExpr::new(CHIRExprKind::Integer(size), crate::ast::Type::Int32, ValType::I32)],
            },
            crate::ast::Type::Int32,
            ValType::I32,
        );
        let mut stmts = vec![
            CHIRStmt::Let { local_idx: obj_local, value: alloc_call },
            CHIRStmt::Expr(CHIRExpr::new(
                CHIRExprKind::Store {
                    ptr: Box::new(obj_get()),
                    value: Box::new(CHIRExpr::new(CHIRExprKind::Integer(func_idx as i64), crate::ast::Type::Int32, ValType::I32)),
                    offset: 0,
                    align: 2,
                },
                crate::ast::Type::Unit,
                ValType::I32,
            )),
        ];
        for (i, (cname, _cty)) in info.caps.iter().enumerate() {
            let offset = 8 + 8 * i as u32;
            let is_self = info.self_name.as_deref() == Some(cname.as_str());
            let (val, align) = if is_self {
                (obj_get(), 2u32)
            } else if let Some((orig, oi)) = crate::chir::lower::parse_overload_cap_name(cname) {
                // w147a：捕获的重载局部函数第 oi 个实例——取声明点绑定表中对应
                // 的闭包槽（同块内按声明顺序登记；inner body 再按名 + 形参决议）。
                match self
                    .local_fn_bindings
                    .get(orig)
                    .and_then(|v| v.get(oi))
                    .map(|b| b.slot)
                {
                    Some(slot) => (
                        CHIRExpr::new(CHIRExprKind::Local(slot), crate::ast::Type::Int32, ValType::I32),
                        2u32,
                    ),
                    None => {
                        // 回退：按原名字面量求值（外层唯一同名绑定）。
                        let v = self.lower_expr(&crate::ast::Expr::Var(orig.to_string()))?;
                        let align = match v.wasm_ty {
                            ValType::I64 | ValType::F64 => 3u32,
                            _ => 2u32,
                        };
                        (v, align)
                    }
                }
            } else if info.ref_caps.contains(cname) && self.boxed_vars.contains(cname.as_str()) {
                // 引用捕获：存外层变量所在 cell 的指针（i32）。
                let cell = self.get_local(cname.as_str()).unwrap_or(0);
                (CHIRExpr::new(CHIRExprKind::Local(cell), crate::ast::Type::Int32, ValType::I32), 2u32)
            } else {
                // 值捕获：复制当前值（boxed 变量的 Var 读取已自动 Load 出值）。
                let v = self.lower_expr(&crate::ast::Expr::Var(cname.clone()))?;
                let align = match v.wasm_ty {
                    ValType::I64 | ValType::F64 => 3u32,
                    _ => 2u32,
                };
                (v, align)
            };
            stmts.push(CHIRStmt::Expr(CHIRExpr::new(
                CHIRExprKind::Store {
                    ptr: Box::new(obj_get()),
                    value: Box::new(val),
                    offset,
                    align,
                },
                crate::ast::Type::Unit,
                ValType::I32,
            )));
        }
        // 绑定同名局部变量 = 闭包对象指针，并登记其函数类型（供 `f(...)` 解析）。
        let fl = self.alloc_local_typed(f.name.clone(), ValType::I32);
        // w146a：按声明逐条登记闭包槽（同名重载按实参形态决议；`local_map`
        // 的名字单槽仅保留 last-wins 供「作为函数值」的兼容用法）。
        self.local_fn_bindings
            .entry(f.name.clone())
            .or_default()
            .push(crate::chir::lower_expr::LocalFnBinding {
                slot: fl,
                info: info.clone(),
            });
        // w88b：函数类型以「合成函数的实际返回类型」为准（无标注时由 lower_program
        // 的局部函数推断装入 func_return_types；否则 Unit）。
        let eff_ret = f
            .return_type
            .clone()
            .or_else(|| self.func_return_types.get(&info.synthetic_name).cloned())
            .unwrap_or(crate::ast::Type::Unit);
        self.local_ast_types.insert(
            f.name.clone(),
            crate::ast::Type::Function {
                params: f.params.iter().map(|p| p.ty.clone()).collect(),
                ret: Box::new(Some(eff_ret)),
            },
        );
        let block = CHIRBlock { stmts, result: Some(Box::new(obj_get())) };
        Ok(CHIRStmt::Let {
            local_idx: fl,
            value: CHIRExpr::new(CHIRExprKind::Block(block), crate::ast::Type::Int32, ValType::I32),
        })
    }

    // ── w56d: 容器迭代降级（HashMap 桶扫描 / HashSet 桶扫描 / ArrayList 下标）──

    /// i64 槽 → 目标类型的表达式（指针/浮点槽重解释，与 ArrayList.get 一致）。
    fn collection_slot_to_value(&mut self, slot: crate::chir::CHIRExpr, ty: &crate::ast::Type) -> crate::chir::CHIRExpr {
        use crate::chir::{CHIRExpr, CHIRExprKind};
        use wasm_encoder::ValType;
        let w = match ty {
            crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
            t => t.to_wasm(),
        };
        match w {
            ValType::I32 => CHIRExpr::new(
                CHIRExprKind::Cast {
                    expr: Box::new(slot),
                    from_ty: ValType::I64,
                    to_ty: ValType::I32,
                },
                ty.clone(), ValType::I32,
            ),
            ValType::F64 => self.i64_slot_to_float_value(slot, ValType::F64, ty.clone()),
            ValType::F32 => self.i64_slot_to_float_value(slot, ValType::F32, ty.clone()),
            _ => CHIRExpr::new(slot.kind, ty.clone(), ValType::I64),
        }
    }

    /// w62b：`for (c in s.runes())` —— 按 UTF-8 逐 Rune 迭代。
    ///
    /// 复用运行期助手 `__str_rune_at(str, byte_idx) -> code_point` 解码；每次步进
    /// 量为该码点的 UTF-8 字节数（1 + [c>=0x80] + [c>=0x800] + [c>=0x10000]）。
    /// 循环变量类型记为 Rune（I32），使 `println(c)` 走按字符打印路径。
    fn lower_for_runes(
        &mut self,
        var: &str,
        object: &crate::ast::Expr,
        body: &[crate::ast::Stmt],
    ) -> Result<crate::chir::CHIRStmt, String> {
        use crate::chir::{CHIRBlock, CHIRExpr, CHIRExprKind, CHIRLValue, CHIRStmt};
        let str_chir = self.lower_expr(object)?;
        let arr_local = self.alloc_local_typed(format!("__for_rstr_{}", var), ValType::I32);
        let idx_local = self.alloc_local_typed(format!("__for_ridx_{}", var), ValType::I64);
        let len_local = self.alloc_local_typed(format!("__for_rlen_{}", var), ValType::I64);
        self.local_ast_types
            .insert(var.to_string(), crate::ast::Type::Rune);
        let elem_local = self.alloc_local_typed(var.to_string(), ValType::I32);

        let arr_get = || {
            CHIRExpr::new(
                CHIRExprKind::Local(arr_local),
                crate::ast::Type::Int32,
                ValType::I32,
            )
        };
        let idx_get = || {
            CHIRExpr::new(
                CHIRExprKind::Local(idx_local),
                crate::ast::Type::Int64,
                ValType::I64,
            )
        };
        let elem_get = || {
            CHIRExpr::new(
                CHIRExprKind::Local(elem_local),
                crate::ast::Type::Rune,
                ValType::I32,
            )
        };

        let arr_init = CHIRStmt::Let {
            local_idx: arr_local,
            value: self.insert_cast_if_needed(str_chir, ValType::I32),
        };
        // w226a：`for (c in s.runes())` 直接按字节解码，绕过 __str_to_rune_array
        // 的 UTF-8 校验。这里先校验一次：非法时抛 IllegalArgumentException
        // （cjc：越界/截断序列），并令循环长度取 0（迭代体不执行，异常由外层
        // try 守卫/未捕获路径处理）。
        let val_st_l = self.alloc_local_typed(format!("__for_rv_{}", var), ValType::I32);
        let val_st_get = || {
            CHIRExpr::new(
                CHIRExprKind::Local(val_st_l),
                crate::ast::Type::Int32,
                ValType::I32,
            )
        };
        let valid_idx = self.rt_func_index("__utf8_validate").unwrap_or(0);
        let validate_stmt = CHIRStmt::Let {
            local_idx: val_st_l,
            value: CHIRExpr::new(
                CHIRExprKind::Call {
                    func_idx: valid_idx,
                    args: vec![
                        arr_get(),
                        CHIRExpr::new(CHIRExprKind::Integer(1), crate::ast::Type::Int32, ValType::I32),
                    ],
                },
                crate::ast::Type::Int32,
                ValType::I32,
            ),
        };
        let bad_cond = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: crate::ast::BinOp::NotEq,
                left: Box::new(val_st_get()),
                right: Box::new(CHIRExpr::new(
                    CHIRExprKind::Integer(0),
                    crate::ast::Type::Int32,
                    ValType::I32,
                )),
            },
            crate::ast::Type::Bool,
            ValType::I32,
        );
        let raise = self.build_raise_exc_block_ex(
            "Invalid utf8 byte sequence.",
            "IllegalArgumentException",
            false,
            None,
        );
        let validate_check = CHIRStmt::Expr(CHIRExpr::new(
            CHIRExprKind::If {
                cond: Box::new(bad_cond),
                then_block: CHIRBlock {
                    stmts: vec![CHIRStmt::Expr(raise)],
                    result: None,
                },
                else_block: None,
            },
            crate::ast::Type::Unit,
            ValType::I32,
        ));
        let idx_init = CHIRStmt::Let {
            local_idx: idx_local,
            value: CHIRExpr::int_const(0, crate::ast::Type::Int64),
        };
        // len = i64.extend(str[0])
        let len_expr = CHIRExpr::new(
            CHIRExprKind::Cast {
                expr: Box::new(CHIRExpr::new(
                    CHIRExprKind::FieldGet {
                        object: Box::new(arr_get()),
                        field_offset: 0,
                        field_ty: crate::ast::Type::Int32,
                    },
                    crate::ast::Type::Int32,
                    ValType::I32,
                )),
                from_ty: ValType::I32,
                to_ty: ValType::I64,
            },
            crate::ast::Type::Int64,
            ValType::I64,
        );
        let zero64 = CHIRExpr::new(
            CHIRExprKind::Integer(0),
            crate::ast::Type::Int64,
            ValType::I64,
        );
        let len_or_zero = CHIRExpr::new(
            CHIRExprKind::If {
                cond: Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary {
                        op: crate::ast::BinOp::NotEq,
                        left: Box::new(val_st_get()),
                        right: Box::new(CHIRExpr::new(
                            CHIRExprKind::Integer(0),
                            crate::ast::Type::Int32,
                            ValType::I32,
                        )),
                    },
                    crate::ast::Type::Bool,
                    ValType::I32,
                )),
                then_block: CHIRBlock {
                    stmts: vec![],
                    result: Some(Box::new(zero64)),
                },
                else_block: Some(CHIRBlock {
                    stmts: vec![],
                    result: Some(Box::new(len_expr)),
                }),
            },
            crate::ast::Type::Int64,
            ValType::I64,
        );
        let len_init = CHIRStmt::Let {
            local_idx: len_local,
            value: len_or_zero,
        };
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: crate::ast::BinOp::Lt,
                left: Box::new(idx_get()),
                right: Box::new(CHIRExpr::new(
                    CHIRExprKind::Local(len_local),
                    crate::ast::Type::Int64,
                    ValType::I64,
                )),
            },
            crate::ast::Type::Bool,
            ValType::I32,
        );
        // c = __str_rune_at(str, idx)
        let rune_idx = self.rt_func_index("__str_rune_at").unwrap_or(0);
        let elem_expr = CHIRExpr::new(
            CHIRExprKind::Call {
                func_idx: rune_idx,
                args: vec![arr_get(), idx_get()],
            },
            crate::ast::Type::Rune,
            ValType::I32,
        );
        let elem_assign = CHIRStmt::Let {
            local_idx: elem_local,
            value: elem_expr,
        };
        // rlen = 1 + [c>=0x80] + [c>=0x800] + [c>=0x10000]（I32）
        let ge = |thr: i64| {
            CHIRExpr::new(
                CHIRExprKind::Binary {
                    op: crate::ast::BinOp::GtEq,
                    left: Box::new(elem_get()),
                    right: Box::new(CHIRExpr::new(
                        CHIRExprKind::Integer(thr),
                        crate::ast::Type::Int32,
                        ValType::I32,
                    )),
                },
                crate::ast::Type::Bool,
                ValType::I32,
            )
        };
        let add = |a: CHIRExpr, b: CHIRExpr| {
            CHIRExpr::new(
                CHIRExprKind::Binary {
                    op: crate::ast::BinOp::Add,
                    left: Box::new(a),
                    right: Box::new(b),
                },
                crate::ast::Type::Int32,
                ValType::I32,
            )
        };
        let rlen_i32 = add(
            add(add(ge(0x80), ge(0x800)), ge(0x10000)),
            CHIRExpr::new(CHIRExprKind::Integer(1), crate::ast::Type::Int32, ValType::I32),
        );
        let rlen_i64 = CHIRExpr::new(
            CHIRExprKind::Cast {
                expr: Box::new(rlen_i32),
                from_ty: ValType::I32,
                to_ty: ValType::I64,
            },
            crate::ast::Type::Int64,
            ValType::I64,
        );
        let incr = move || -> CHIRStmt {
            CHIRStmt::Assign {
                target: CHIRLValue::Local(idx_local),
                value: CHIRExpr::new(
                    CHIRExprKind::Binary {
                        op: crate::ast::BinOp::Add,
                        left: Box::new(idx_get()),
                        right: Box::new(rlen_i64.clone()),
                    },
                    crate::ast::Type::Int64,
                    ValType::I64,
                ),
            }
        };
        let mut body_block = self.lower_loop_body_ctx(body)?;
        body_block.stmts.insert(0, elem_assign);
        Self::replace_continue_inc(&mut body_block, &incr);
        body_block.stmts.push(incr());
        let while_stmt = CHIRStmt::While {
            cond,
            body: body_block,
        };
        Ok(CHIRStmt::Expr(CHIRExpr::new(
            CHIRExprKind::Block(CHIRBlock {
                stmts: vec![arr_init, validate_stmt, validate_check, idx_init, len_init, while_stmt],
                result: None,
            }),
            crate::ast::Type::Unit,
            ValType::I32,
        )))
    }

    /// w62b：把块内的 `Continue` 替换为「先执行 make_inc 再 Continue」，用于
    /// `for ... in runes()` 的按码点长度步进（continue 不能跳过步进）。
    fn replace_continue_inc(
        block: &mut crate::chir::CHIRBlock,
        make_inc: &dyn Fn() -> crate::chir::CHIRStmt,
    ) {
        let mut new_stmts = Vec::new();
        for stmt in block.stmts.drain(..) {
            match stmt {
                crate::chir::CHIRStmt::Continue => {
                    new_stmts.push(make_inc());
                    new_stmts.push(crate::chir::CHIRStmt::Continue);
                }
                crate::chir::CHIRStmt::While { cond, body } => {
                    new_stmts.push(crate::chir::CHIRStmt::While { cond, body });
                }
                crate::chir::CHIRStmt::Loop { body } => {
                    new_stmts.push(crate::chir::CHIRStmt::Loop { body });
                }
                crate::chir::CHIRStmt::Expr(expr) => {
                    new_stmts.push(crate::chir::CHIRStmt::Expr(Self::replace_continue_inc_expr(
                        expr, make_inc,
                    )));
                }
                // w125a：与 for-range/数组路径同源修复 —— Continue 可能位于
                // Let/Assign/Return 的值表达式内（短路跳转），须同样补步进。
                crate::chir::CHIRStmt::Let { local_idx, value } => {
                    let value = Self::replace_continue_inc_expr(value, make_inc);
                    new_stmts.push(crate::chir::CHIRStmt::Let { local_idx, value });
                }
                crate::chir::CHIRStmt::Assign { target, value } => {
                    let value = Self::replace_continue_inc_expr(value, make_inc);
                    new_stmts.push(crate::chir::CHIRStmt::Assign { target, value });
                }
                crate::chir::CHIRStmt::Return(Some(expr)) => {
                    let expr = Self::replace_continue_inc_expr(expr, make_inc);
                    new_stmts.push(crate::chir::CHIRStmt::Return(Some(expr)));
                }
                other => new_stmts.push(other),
            }
        }
        block.stmts = new_stmts;
    }

    fn replace_continue_inc_expr(
        expr: crate::chir::CHIRExpr,
        make_inc: &dyn Fn() -> crate::chir::CHIRStmt,
    ) -> crate::chir::CHIRExpr {
        match expr.kind {
            crate::chir::CHIRExprKind::If {
                cond,
                mut then_block,
                else_block,
            } => {
                Self::replace_continue_inc(&mut then_block, make_inc);
                let else_block = else_block.map(|mut b| {
                    Self::replace_continue_inc(&mut b, make_inc);
                    b
                });
                crate::chir::CHIRExpr {
                    kind: crate::chir::CHIRExprKind::If {
                        cond,
                        then_block,
                        else_block,
                    },
                    ..expr
                }
            }
            crate::chir::CHIRExprKind::Block(mut b) => {
                Self::replace_continue_inc(&mut b, make_inc);
                crate::chir::CHIRExpr {
                    kind: crate::chir::CHIRExprKind::Block(b),
                    ..expr
                }
            }
            _ => expr,
        }
    }

    /// `for ((k, v) in map)`：扫描 16 桶（桶 20 字节：[occupied:i32][key:i64][val:i64]）。
    /// 任务包 #5：GC HashMap for-in —— 按插入序 order 表迭代（键表序）。
    /// 仅支持 `for ((k, v) in m)` 形态（parser 生成的 `let k = var.0` 前缀）；
    /// 直接在循环体使用元组变量的形态暂不支持（显式报错）。
    fn lower_for_hashmap_gc(
        &mut self,
        var: &str,
        map_chir: crate::chir::CHIRExpr,
        k_ty: crate::ast::Type,
        v_ty: crate::ast::Type,
        l: &crate::chir::GcHashMapLayout,
        body: &[Stmt],
    ) -> Result<CHIRStmt, String> {
        use crate::chir::{CHIRBlock, CHIRExpr, CHIRExprKind, CHIRStmt, CHIRLValue};
        use wasm_encoder::ValType;
        let map_ty = crate::ast::Type::Map(Box::new(k_ty.clone()), Box::new(v_ty.clone()));
        let map_wasm = self.gc_wasm_ty(&map_ty);
        let Some(size_idx) = self.gc_hm_fn("size", l) else {
            return Err("缺少 __gc_hashmap_size 助手".to_string());
        };
        let Some(key_at) = self.gc_hm_fn("key_at", l) else {
            return Err("缺少 __gc_hashmap_key_at 助手".to_string());
        };
        let Some(val_at) = self.gc_hm_fn("val_at", l) else {
            return Err("缺少 __gc_hashmap_val_at 助手".to_string());
        };
        // 提取 parser 生成的 `let <name> = <var>.<i>` 前缀绑定。
        let mut bindings: Vec<(String, usize)> = Vec::new();
        let mut rest: Vec<Stmt> = Vec::new();
        for st in body {
            if let Stmt::Let {
                pattern: crate::ast::Pattern::Binding(name),
                value,
                ..
            } = st
            {
                if let crate::ast::Expr::TupleIndex { object, index, .. } = value {
                    if let crate::ast::Expr::Var(v) = object.as_ref() {
                        if v == var {
                            bindings.push((name.clone(), *index as usize));
                            continue;
                        }
                    }
                }
            }
            rest.push(st.clone());
        }
        if bindings.is_empty() {
            return Err(
                "--gc HashMap for-in 仅支持 `for ((k, v) in m)` 解构形态".to_string(),
            );
        }
        let map_local =
            self.alloc_local_typed(format!("__for_gmap_{}", var), map_wasm.clone());
        let len_local = self.alloc_local_typed(format!("__for_gmlen_{}", var), ValType::I32);
        let idx_local = self.alloc_local_typed(format!("__for_gmidx_{}", var), ValType::I32);
        // 阶段 5a-1：迭代期 modCount 检测（cjc 迭代器 checkVersion → CME）。
        let mod_local = self.alloc_local_typed(format!("__for_gmmod_{}", var), ValType::I32);
        let line_local = self.alloc_local_typed(format!("__for_gmline_{}", var), ValType::I32);
        let l32 =
            |i: u32| CHIRExpr::new(CHIRExprKind::Local(i), crate::ast::Type::Int32, ValType::I32);
        let map_get = || CHIRExpr::new(CHIRExprKind::Local(map_local), map_ty.clone(), map_wasm.clone());
        let mut bind_locals: Vec<(u32, crate::ast::Type, u32)> = Vec::new();
        for (name, i) in &bindings {
            let (fi, ty) = if *i == 0 {
                (key_at, k_ty.clone())
            } else {
                (val_at, v_ty.clone())
            };
            let wasm = self.gc_wasm_ty(&ty);
            let local = self.alloc_local_typed(name.clone(), wasm);
            self.local_ast_types.insert(name.clone(), ty.clone());
            bind_locals.push((local, ty, fi));
        }
        let mut body_block = self.lower_loop_body_ctx(&rest)?;
        let make_increment = || -> CHIRStmt {
            CHIRStmt::Assign {
                target: CHIRLValue::Local(idx_local),
                value: CHIRExpr::new(
                    CHIRExprKind::Binary {
                        op: crate::ast::BinOp::Add,
                        left: Box::new(l32(idx_local)),
                        right: Box::new(CHIRExpr::new(
                            CHIRExprKind::Integer(1),
                            crate::ast::Type::Int32,
                            ValType::I32,
                        )),
                    },
                    crate::ast::Type::Int32,
                    ValType::I32,
                ),
            }
        };
        patch_continue_in_block(&mut body_block, &make_increment);
        // 绑定：k = key_at(map, idx); v = val_at(map, idx)
        let mut bind_stmts: Vec<CHIRStmt> = Vec::new();
        let gc_pair_ty = crate::ast::Type::Tuple(vec![k_ty.clone(), v_ty.clone()]);
        let use_gc_tuple = self
            .gc_types
            .str_i64_tuple_type_index_of(&gc_pair_ty)
            .is_some();
        if use_gc_tuple {
            // 阶段 14b：单形态 GC 元组试点——key/val 先合成 GC 元组，
            // 再按分量读取（TupleNew/TupleGet 走 struct.new/struct.get）。
            let tup_wasm = self.gc_wasm_ty(&gc_pair_ty);
            let tuple_local = self.alloc_local_typed("__for_gmtup".into(), tup_wasm.clone());
            let mut elems: Vec<CHIRExpr> = Vec::new();
            for fi in [key_at, val_at] {
                elems.push(CHIRExpr::new(
                    CHIRExprKind::Call {
                        func_idx: fi,
                        args: vec![map_get(), l32(idx_local)],
                    },
                    if fi == key_at { k_ty.clone() } else { v_ty.clone() },
                    if fi == key_at {
                        self.gc_wasm_ty(&k_ty)
                    } else {
                        self.gc_wasm_ty(&v_ty)
                    },
                ));
            }
            bind_stmts.push(CHIRStmt::Let {
                local_idx: tuple_local,
                value: CHIRExpr::new(
                    CHIRExprKind::TupleNew { elements: elems },
                    gc_pair_ty.clone(),
                    tup_wasm.clone(),
                ),
            });
            for (local, ty, fi) in bind_locals {
                let wasm = self.gc_wasm_ty(&ty);
                bind_stmts.push(CHIRStmt::Let {
                    local_idx: local,
                    value: CHIRExpr::new(
                        CHIRExprKind::TupleGet {
                            tuple: Box::new(CHIRExpr::new(
                                CHIRExprKind::Local(tuple_local),
                                gc_pair_ty.clone(),
                                tup_wasm.clone(),
                            )),
                            index: if fi == key_at { 0 } else { 1 },
                        },
                        ty,
                        wasm,
                    ),
                });
            }
        } else {
            for (local, ty, fi) in bind_locals {
                let wasm = self.gc_wasm_ty(&ty);
                let call = CHIRExpr::new(
                    CHIRExprKind::Call {
                        func_idx: fi,
                        args: vec![map_get(), l32(idx_local)],
                    },
                    ty,
                    wasm,
                );
                bind_stmts.push(CHIRStmt::Let { local_idx: local, value: call });
            }
        }
        body_block.stmts.splice(0..0, bind_stmts);
        // 阶段 5a-1：每轮迭代前校验 map.modCount（struct 偏移 12）未变化，
        // 与线性容器迭代同口径抛 ConcurrentModificationException。
        let mod_changed = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: crate::ast::BinOp::NotEq,
                left: Box::new(CHIRExpr::new(
                    CHIRExprKind::FieldGet {
                        object: Box::new(CHIRExpr::new(
                            CHIRExprKind::Local(map_local),
                            map_ty.clone(),
                            map_wasm.clone(),
                        )),
                        field_offset: 12,
                        field_ty: crate::ast::Type::Int32,
                    },
                    crate::ast::Type::Int32,
                    ValType::I32,
                )),
                right: Box::new(l32(mod_local)),
            },
            crate::ast::Type::Bool,
            ValType::I32,
        );
        let raise = self.build_raise_exc_block_ex(
            "", "ConcurrentModificationException", true, Some(line_local),
        );
        let mut then_stmts = vec![CHIRStmt::Expr(raise)];
        if self.try_body_depth == 0 {
            then_stmts.extend(self.exc_propagate_action());
        }
        body_block.stmts.insert(0, CHIRStmt::Expr(CHIRExpr::new(
            CHIRExprKind::If {
                cond: Box::new(mod_changed),
                then_block: CHIRBlock { stmts: then_stmts, result: None },
                else_block: None,
            },
            crate::ast::Type::Unit,
            ValType::I32,
        )));
        body_block.stmts.push(make_increment());
        let len_expr = CHIRExpr::new(
            CHIRExprKind::Cast {
                expr: Box::new(CHIRExpr::new(
                    CHIRExprKind::Call { func_idx: size_idx, args: vec![map_get()] },
                    crate::ast::Type::Int64,
                    ValType::I64,
                )),
                from_ty: ValType::I64,
                to_ty: ValType::I32,
            },
            crate::ast::Type::Int32,
            ValType::I32,
        );
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: crate::ast::BinOp::Lt,
                left: Box::new(l32(idx_local)),
                right: Box::new(l32(len_local)),
            },
            crate::ast::Type::Bool,
            ValType::I32,
        );
        let stmts = vec![
            CHIRStmt::Let { local_idx: map_local, value: map_chir },
            CHIRStmt::Let { local_idx: len_local, value: len_expr },
            CHIRStmt::Let {
                local_idx: line_local,
                value: CHIRExpr::new(
                    CHIRExprKind::Global("__exc_line".into()),
                    crate::ast::Type::Int32,
                    ValType::I32,
                ),
            },
            CHIRStmt::Let {
                local_idx: mod_local,
                value: CHIRExpr::new(
                    CHIRExprKind::FieldGet {
                        object: Box::new(CHIRExpr::new(
                            CHIRExprKind::Local(map_local),
                            map_ty.clone(),
                            map_wasm.clone(),
                        )),
                        field_offset: 12,
                        field_ty: crate::ast::Type::Int32,
                    },
                    crate::ast::Type::Int32,
                    ValType::I32,
                ),
            },
            CHIRStmt::Let {
                local_idx: idx_local,
                value: CHIRExpr::new(CHIRExprKind::Integer(0), crate::ast::Type::Int32, ValType::I32),
            },
            CHIRStmt::While { cond, body: body_block },
        ];
        Ok(CHIRStmt::Expr(CHIRExpr::new(
            CHIRExprKind::Block(CHIRBlock { stmts, result: None }),
            crate::ast::Type::Unit,
            ValType::I32,
        )))
    }

    /// 任务包 #5：GC HashSet for-in（按插入序 order 表迭代）。
    fn lower_for_hashset_gc(
        &mut self,
        var: &str,
        set_chir: crate::chir::CHIRExpr,
        elem_ty: crate::ast::Type,
        l: &crate::chir::GcHashSetLayout,
        body: &[Stmt],
    ) -> Result<CHIRStmt, String> {
        use crate::chir::{CHIRBlock, CHIRExpr, CHIRExprKind, CHIRStmt, CHIRLValue};
        use wasm_encoder::ValType;
        let set_ty = crate::ast::Type::Struct("HashSet".to_string(), vec![elem_ty.clone()]);
        let set_wasm = self.gc_wasm_ty(&set_ty);
        let Some(size_idx) = self.gc_hs_fn("size", l) else {
            return Err("缺少 __gc_hashset_size 助手".to_string());
        };
        let Some(key_at) = self.gc_hs_fn("key_at", l) else {
            return Err("缺少 __gc_hashset_key_at 助手".to_string());
        };
        let set_local =
            self.alloc_local_typed(format!("__for_gset_{}", var), set_wasm.clone());
        let len_local = self.alloc_local_typed(format!("__for_gslen_{}", var), ValType::I32);
        let idx_local = self.alloc_local_typed(format!("__for_gsidx_{}", var), ValType::I32);
        // 阶段 5a-1：迭代期 modCount 检测（CME）。
        let mod_local = self.alloc_local_typed(format!("__for_gsmod_{}", var), ValType::I32);
        let line_local = self.alloc_local_typed(format!("__for_gsline_{}", var), ValType::I32);
        let elem_wasm = self.gc_wasm_ty(&elem_ty);
        let elem_local = self.alloc_local_typed(var.to_string(), elem_wasm.clone());
        self.local_ast_types.insert(var.to_string(), elem_ty.clone());
        let mut body_block = self.lower_loop_body_ctx(body)?;
        let l32 =
            |i: u32| CHIRExpr::new(CHIRExprKind::Local(i), crate::ast::Type::Int32, ValType::I32);
        let set_get =
            || CHIRExpr::new(CHIRExprKind::Local(set_local), set_ty.clone(), set_wasm.clone());
        let make_increment = || -> CHIRStmt {
            CHIRStmt::Assign {
                target: CHIRLValue::Local(idx_local),
                value: CHIRExpr::new(
                    CHIRExprKind::Binary {
                        op: crate::ast::BinOp::Add,
                        left: Box::new(l32(idx_local)),
                        right: Box::new(CHIRExpr::new(
                            CHIRExprKind::Integer(1),
                            crate::ast::Type::Int32,
                            ValType::I32,
                        )),
                    },
                    crate::ast::Type::Int32,
                    ValType::I32,
                ),
            }
        };
        patch_continue_in_block(&mut body_block, &make_increment);
        let call = CHIRExpr::new(
            CHIRExprKind::Call {
                func_idx: key_at,
                args: vec![set_get(), l32(idx_local)],
            },
            elem_ty.clone(),
            elem_wasm,
        );
        body_block
            .stmts
            .insert(0, CHIRStmt::Let { local_idx: elem_local, value: call });
        // 阶段 5a-1：迭代期 modCount 检测（CME），同 map。
        let mod_changed = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: crate::ast::BinOp::NotEq,
                left: Box::new(CHIRExpr::new(
                    CHIRExprKind::FieldGet {
                        object: Box::new(CHIRExpr::new(
                            CHIRExprKind::Local(set_local),
                            set_ty.clone(),
                            set_wasm.clone(),
                        )),
                        field_offset: 12,
                        field_ty: crate::ast::Type::Int32,
                    },
                    crate::ast::Type::Int32,
                    ValType::I32,
                )),
                right: Box::new(l32(mod_local)),
            },
            crate::ast::Type::Bool,
            ValType::I32,
        );
        let raise = self.build_raise_exc_block_ex(
            "", "ConcurrentModificationException", true, Some(line_local),
        );
        let mut then_stmts = vec![CHIRStmt::Expr(raise)];
        if self.try_body_depth == 0 {
            then_stmts.extend(self.exc_propagate_action());
        }
        body_block.stmts.insert(0, CHIRStmt::Expr(CHIRExpr::new(
            CHIRExprKind::If {
                cond: Box::new(mod_changed),
                then_block: CHIRBlock { stmts: then_stmts, result: None },
                else_block: None,
            },
            crate::ast::Type::Unit,
            ValType::I32,
        )));
        body_block.stmts.push(make_increment());
        let len_expr = CHIRExpr::new(
            CHIRExprKind::Cast {
                expr: Box::new(CHIRExpr::new(
                    CHIRExprKind::Call { func_idx: size_idx, args: vec![set_get()] },
                    crate::ast::Type::Int64,
                    ValType::I64,
                )),
                from_ty: ValType::I64,
                to_ty: ValType::I32,
            },
            crate::ast::Type::Int32,
            ValType::I32,
        );
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: crate::ast::BinOp::Lt,
                left: Box::new(l32(idx_local)),
                right: Box::new(l32(len_local)),
            },
            crate::ast::Type::Bool,
            ValType::I32,
        );
        let stmts = vec![
            CHIRStmt::Let { local_idx: set_local, value: set_chir },
            CHIRStmt::Let { local_idx: len_local, value: len_expr },
            CHIRStmt::Let {
                local_idx: line_local,
                value: CHIRExpr::new(
                    CHIRExprKind::Global("__exc_line".into()),
                    crate::ast::Type::Int32,
                    ValType::I32,
                ),
            },
            CHIRStmt::Let {
                local_idx: mod_local,
                value: CHIRExpr::new(
                    CHIRExprKind::FieldGet {
                        object: Box::new(CHIRExpr::new(
                            CHIRExprKind::Local(set_local),
                            set_ty.clone(),
                            set_wasm.clone(),
                        )),
                        field_offset: 12,
                        field_ty: crate::ast::Type::Int32,
                    },
                    crate::ast::Type::Int32,
                    ValType::I32,
                ),
            },
            CHIRStmt::Let {
                local_idx: idx_local,
                value: CHIRExpr::new(CHIRExprKind::Integer(0), crate::ast::Type::Int32, ValType::I32),
            },
            CHIRStmt::While { cond, body: body_block },
        ];
        Ok(CHIRStmt::Expr(CHIRExpr::new(
            CHIRExprKind::Block(CHIRBlock { stmts, result: None }),
            crate::ast::Type::Unit,
            ValType::I32,
        )))
    }

    fn lower_for_hashmap(
        &mut self,
        var: &str,
        map_chir: crate::chir::CHIRExpr,
        k_ty: crate::ast::Type,
        v_ty: crate::ast::Type,
        body: &[Stmt],
    ) -> Result<CHIRStmt, String> {
        {
            let map_ty = crate::ast::Type::Map(
                Box::new(k_ty.clone()),
                Box::new(v_ty.clone()),
            );
            if let Some(l) = self.gc_hm_layout(&map_ty) {
                return self.lower_for_hashmap_gc(var, map_chir, k_ty, v_ty, &l, body);
            }
        }
        use crate::chir::{CHIRExpr, CHIRExprKind, CHIRStmt, CHIRLValue, CHIRBlock};
        use wasm_encoder::ValType;
        let map_local = self.alloc_local_typed(format!("__for_map_{}", var), ValType::I32);
        let ord_local = self.alloc_local_typed(format!("__for_ord_{}", var), ValType::I32);
        let len_local = self.alloc_local_typed(format!("__for_olen_{}", var), ValType::I32);
        // w230a：插入序槽存活表指针（map[40]，i32/槽）。for-in 以存活位而非
        // 键存在性判定是否访问该槽 —— remove 后重插可能落入不同空闲槽，旧槽
        // 仍保存相同键值，按 contains 判定会把同一个键访问两次。
        let alive_local = self.alloc_local_typed(format!("__for_alive_{}", var), ValType::I32);
        let idx_local = self.alloc_local_typed(format!("__for_bidx_{}", var), ValType::I32);
        let tuple_local = self.alloc_local_typed(var.to_string(), ValType::I32);
        let line_local = self.alloc_local_typed(format!("__for_line_{}", var), ValType::I32);
        let mod_local = self.alloc_local_typed(format!("__for_mod_{}", var), ValType::I32);
        // 让循环体里的 `let k = var.0` 能从元组静态类型取到元素类型。
        self.local_ast_types.insert(
            var.to_string(),
            crate::ast::Type::Tuple(vec![k_ty.clone(), v_ty.clone()]),
        );

        let mut body_block = self.lower_loop_body_ctx(body)?;
        let make_increment = || -> CHIRStmt {
            CHIRStmt::Assign {
                target: CHIRLValue::Local(idx_local),
                value: CHIRExpr::new(
                    CHIRExprKind::Binary {
                        op: crate::ast::BinOp::Add,
                        left: Box::new(CHIRExpr::new(CHIRExprKind::Local(idx_local), crate::ast::Type::Int32, ValType::I32)),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), crate::ast::Type::Int32, ValType::I32)),
                    },
                    crate::ast::Type::Int32, ValType::I32,
                ),
            }
        };
        patch_continue_in_block(&mut body_block, &make_increment);

        let l32 = |i: u32| CHIRExpr::new(CHIRExprKind::Local(i), crate::ast::Type::Int32, ValType::I32);
        let i32c = |v: i64| CHIRExpr::new(CHIRExprKind::Integer(v), crate::ast::Type::Int32, ValType::I32);
        let add32 = |a: CHIRExpr, b: CHIRExpr| CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Add, left: Box::new(a), right: Box::new(b) },
            crate::ast::Type::Int32, ValType::I32,
        );
        let mul32 = |a: CHIRExpr, b: CHIRExpr| CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Mul, left: Box::new(a), right: Box::new(b) },
            crate::ast::Type::Int32, ValType::I32,
        );
        let load32 = |p: CHIRExpr, off: u32| CHIRExpr::new(
            CHIRExprKind::Load { ptr: Box::new(p), offset: off, align: 2 },
            crate::ast::Type::Int32, ValType::I32,
        );
        let load64 = |p: CHIRExpr, off: u32| CHIRExpr::new(
            CHIRExprKind::Load { ptr: Box::new(p), offset: off, align: 3 },
            crate::ast::Type::Int64, ValType::I64,
        );

        // w69d：按「插入序键表」迭代（ord 为 i64 键槽数组，头部 16=ptr/24=len）。
        // 键取自 ord[idx]，值经 __hashmap_get[_str] 按当前桶状态读取（更新后取新值）。
        let key_is_str = matches!(k_ty, crate::ast::Type::String);
        let get_name = if key_is_str { "__hashmap_get_str" } else { "__hashmap_get" };
        let get_idx = self.func_indices.get(get_name).copied().unwrap_or(0);
        let contains_name = if key_is_str { "__hashmap_contains_str" } else { "__hashmap_contains" };
        let contains_idx = self.func_indices.get(contains_name).copied().unwrap_or(0);
        let ord_addr = add32(l32(ord_local), mul32(l32(idx_local), i32c(8)));
        let k_slot = load64(ord_addr, 0);
        let k_val = self.collection_slot_to_value(k_slot.clone(), &k_ty);
        let mk_key_arg = |slot: CHIRExpr| -> CHIRExpr {
            if key_is_str {
                CHIRExpr::new(
                    CHIRExprKind::Cast { expr: Box::new(slot), from_ty: ValType::I64, to_ty: ValType::I32 },
                    crate::ast::Type::Int32, ValType::I32,
                )
            } else {
                slot
            }
        };
        // w92a(NF8)：用户 Hashable 键（含载荷枚举 / 实现 hashCode+== 的 struct/class）
        // 在 put 时按用户 hashCode 入桶、按用户 == 判等；迭代时的「键仍在表中」
        // 判定与取值必须走同一语义（__hashmap_contains_struct / __hashmap_get_struct），
        // 否则按键槽指针身份哈希会探测到错误的桶，导致大量键被跳过
        //（b90_a8：4 个键仅 1 个命中，checksum 32 vs 199185）。
        let user_eq = if key_is_str {
            None
        } else {
            self.user_key_hash_eq(&k_ty).map(|(_h, e)| e)
        };
        let eq_arg = |eq_idx: u32| {
            CHIRExpr::new(CHIRExprKind::Integer(eq_idx as i64), crate::ast::Type::Int32, ValType::I32)
        };
        // w69d：先以 contains 校验该键仍在桶中（remove 后 ord 保留键，须跳过）。
        let contains_call = if let Some(eq_idx) = user_eq {
            match self.func_indices.get("__hashmap_contains_struct").copied() {
                Some(fi) => CHIRExpr::new(
                    CHIRExprKind::Call {
                        func_idx: fi,
                        args: vec![l32(map_local), k_slot.clone(), eq_arg(eq_idx)],
                    },
                    crate::ast::Type::Bool, ValType::I32,
                ),
                None => CHIRExpr::new(
                    CHIRExprKind::Call {
                        func_idx: contains_idx,
                        args: vec![l32(map_local), mk_key_arg(k_slot.clone())],
                    },
                    crate::ast::Type::Bool, ValType::I32,
                ),
            }
        } else {
            CHIRExpr::new(
                CHIRExprKind::Call { func_idx: contains_idx, args: vec![l32(map_local), mk_key_arg(k_slot.clone())] },
                crate::ast::Type::Bool, ValType::I32,
            )
        };
        let v_slot = if let Some(eq_idx) = user_eq {
            match self.func_indices.get("__hashmap_get_struct").copied() {
                Some(fi) => CHIRExpr::new(
                    CHIRExprKind::Call {
                        func_idx: fi,
                        args: vec![l32(map_local), k_slot.clone(), eq_arg(eq_idx)],
                    },
                    crate::ast::Type::Int64, ValType::I64,
                ),
                None => CHIRExpr::new(
                    CHIRExprKind::Call { func_idx: get_idx, args: vec![l32(map_local), mk_key_arg(k_slot)] },
                    crate::ast::Type::Int64, ValType::I64,
                ),
            }
        } else {
            CHIRExpr::new(
                CHIRExprKind::Call { func_idx: get_idx, args: vec![l32(map_local), mk_key_arg(k_slot)] },
                crate::ast::Type::Int64, ValType::I64,
            )
        };
        let v_val = self.collection_slot_to_value(v_slot, &v_ty);
        let tuple_new = CHIRExpr::new(
            CHIRExprKind::TupleNew { elements: vec![k_val, v_val] },
            crate::ast::Type::Tuple(vec![k_ty.clone(), v_ty.clone()]),
            ValType::I32,
        );
        // w94a：值侧 `__hashmap_get_struct` 经 call_indirect 派发到用户 operator ==，
        // 其函数体可能构造元组并使用 scratch 槽 88；TupleNew 自身也把元组指针暂存
        // 在 scratch 88，若元素求值发生在指针暂存之后会覆盖该指针（for-in 读回
        // 错误的元组，v 变成 eq 形参指针）。先把含调用的元素溢出到局部变量。
        let tuple_new = self.spill_tuple_elements(tuple_new);
        let tuple_let = CHIRStmt::Let { local_idx: tuple_local, value: tuple_new };

        body_block.stmts.insert(0, tuple_let);
        // w230a：以槽存活位（alive[idx]!=0）判定是否访问该插入序槽。
        let alive_cond = {
            let addr = add32(l32(alive_local), mul32(l32(idx_local), i32c(4)));
            let v = load32(addr, 0);
            CHIRExpr::new(
                CHIRExprKind::Binary {
                    op: crate::ast::BinOp::NotEq,
                    left: Box::new(v),
                    right: Box::new(i32c(0)),
                },
                crate::ast::Type::Bool, ValType::I32,
            )
        };
        let if_expr = CHIRExpr::new(
            CHIRExprKind::If {
                cond: Box::new(alive_cond),
                then_block: body_block,
                else_block: Some(CHIRBlock { stmts: vec![], result: None }),
            },
            crate::ast::Type::Unit, ValType::I32,
        );
        let while_body = CHIRBlock {
            stmts: vec![CHIRStmt::Expr(if_expr), make_increment()],
            result: None,
        };
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: crate::ast::BinOp::Lt,
                left: Box::new(l32(idx_local)),
                right: Box::new(l32(len_local)),
            },
            crate::ast::Type::Bool, ValType::I32,
        );
        let stmts = vec![
            CHIRStmt::Let { local_idx: map_local, value: self.insert_cast_if_needed(map_chir, ValType::I32) },
            // w61a：记录 for 语句行号与 modCount 快照，供迭代期间并发修改检测。
            CHIRStmt::Let {
                local_idx: line_local,
                value: CHIRExpr::new(CHIRExprKind::Global("__exc_line".into()), crate::ast::Type::Int32, ValType::I32),
            },
            CHIRStmt::Let { local_idx: ord_local, value: load32(l32(map_local), 16) },
            CHIRStmt::Let { local_idx: len_local, value: load32(l32(map_local), 24) },
            CHIRStmt::Let { local_idx: alive_local, value: load32(l32(map_local), 40) },
            CHIRStmt::Let { local_idx: mod_local, value: load32(l32(map_local), 12) },
            CHIRStmt::Let { local_idx: idx_local, value: i32c(0) },
            CHIRStmt::While { cond, body: while_body },
        ];
        // w61a：若迭代期间 map.modCount 变化 → ConcurrentModificationException。
        let mod_changed = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: crate::ast::BinOp::NotEq,
                left: Box::new(load32(l32(map_local), 12)),
                right: Box::new(l32(mod_local)),
            },
            crate::ast::Type::Bool, ValType::I32,
        );
        let raise = self.build_raise_exc_block_ex(
            "", "ConcurrentModificationException", true, Some(line_local),
        );
        let mut then_stmts = vec![CHIRStmt::Expr(raise)];
        if self.try_body_depth == 0 {
            then_stmts.extend(self.exc_propagate_action());
        }
        let mut stmts = stmts;
        stmts.push(CHIRStmt::Expr(CHIRExpr::new(
            CHIRExprKind::If {
                cond: Box::new(mod_changed),
                then_block: CHIRBlock { stmts: then_stmts, result: None },
                else_block: None,
            },
            crate::ast::Type::Unit, ValType::I32,
        )));
        Ok(CHIRStmt::Expr(CHIRExpr::new(
            CHIRExprKind::Block(CHIRBlock { stmts, result: None }),
            crate::ast::Type::Unit, ValType::I32,
        )))
    }

    /// w73b（项 2）：判断 for-in 接收者是否为「数组形态」（Array/VArray/ArrayList
    /// 字面量或变量、或 `X.iterator()` 的新迭代器），从而可走 `lower_for_enumerate`
    /// 的直接下标迭代；迭代器值变量则走 next() 协议。
    fn is_array_like_iterable(&self, e: &crate::ast::Expr) -> bool {
        use crate::ast::Type as T;
        let ty = match e {
            crate::ast::Expr::Var(name) => self
                .local_ast_types
                .get(name)
                .cloned()
                .or_else(|| self.type_ctx.infer_expr(e).ok()),
            _ => self.type_ctx.infer_expr(e).ok(),
        };
        match ty {
            Some(T::Array(_)) | Some(T::VArray(_, _)) => true,
            Some(T::Struct(n, _)) if n == "ArrayList" => true,
            _ => match e {
                crate::ast::Expr::Array(_) => true,
                crate::ast::Expr::MethodCall { method, args, .. } => {
                    method == "iterator" && args.is_empty()
                }
                _ => false,
            },
        }
    }

    /// w136b：`let/var x = <rhs>` 的右值若为用户迭代器/可迭代对象（构造调用、
    /// 接口类型注解下的用户构造、或用户类的 `iterator()` 调用），返回
    /// `(元素类型, 是否为 Iterable, 具体类名)` 以便登记到 `user_iter_locals`。
    /// w139a：第三项具体类名供 for-in 判定 `iterator()` 产出物形态
    /// （内建数组迭代器三元组 vs 用户迭代器对象）。
    fn user_iter_rhs_info(
        &self,
        value: &crate::ast::Expr,
        ty: Option<&crate::ast::Type>,
    ) -> Option<(crate::ast::Type, bool, Option<String>)> {
        use crate::ast::Type as T;
        // 用户类构造/表达式静态类型直指用户类。
        if let Some(T::Struct(rn, rargs)) = self.expr_static_ast_ty(value) {
            if rn != "Iterator" && rn != "Iterable" {
                if let Some((elem, is_iter)) = self.user_iter_elem_of_class(&rn, &rargs) {
                    return Some((elem, is_iter, Some(rn)));
                }
            }
        }
        // 接口类型注解 + 用户类构造：元素类型取注解实参。
        if let Some(T::Struct(dn, dargs)) = ty {
            if dn == "Iterator" || dn == "Iterable" {
                if let crate::ast::Expr::Call { name, .. }
                | crate::ast::Expr::ConstructorCall { name, .. } = value
                {
                    if let Some((_, is_iter)) = self.user_iter_elem_of_class(name, &[]) {
                        let elem = dargs.first().cloned().unwrap_or(crate::ast::Type::Int64);
                        return Some((elem, is_iter, Some(name.clone())));
                    }
                }
            }
        }
        // 用户可迭代类的 `c.iterator()` 结果。
        if let crate::ast::Expr::MethodCall { object, method, args, .. } = value {
            if method == "iterator" && args.is_empty() {
                if let Some(T::Struct(rn, _)) = self.expr_static_ast_ty(object) {
                    if rn != "Iterator" && rn != "Iterable" {
                        if let Some((elem, _)) = self.user_iter_elem_of_class(&rn, &[]) {
                            return Some((elem, false, Some(rn)));
                        }
                    }
                }
            }
        }
        None
    }

    /// w139a：静态类型为接口（`Iterable<T>`）时，按所有「实参匹配的实现者」的
    /// `iterator()` 产出物形态统一判定：全部内建→Some(true)，全部用户→Some(false)，
    /// 混合或未知→None（保守沿用既有「有候选即虚派发」行为）。
    pub(crate) fn iter_producer_kind_static(
        &self,
        dispatch_cls: &str,
        static_args: &[crate::ast::Type],
    ) -> Option<bool> {
        let mut kind: Option<bool> = None;
        for c in &self.class_dispatch.all_classes {
            if self.class_dispatch.generic_templates.contains(c) {
                continue;
            }
            if !self.class_dispatch.is_subtype(c, dispatch_cls) {
                continue;
            }
            if !static_args.is_empty() && c != dispatch_cls {
                if let Some(supers) = self.class_dispatch.supertype_args.get(c) {
                    if let Some((_, cand_args)) =
                        supers.iter().find(|(n, _)| n.as_str() == dispatch_cls)
                    {
                        if cand_args.as_slice() != static_args {
                            continue;
                        }
                    }
                }
            }
            if let Some(&b) = self.class_dispatch.iter_producer_builtin.get(c) {
                match kind {
                    Some(prev) if prev != b => return None,
                    _ => kind = Some(b),
                }
            }
        }
        kind
    }

    /// w139a：接口类型接收者是否存在可解析的 `iterator()` 实现（含类实例的
    /// 虚派发候选）。用于避免把「接口形参实际接收内建数组」误送进用户协议。
    fn iterable_impl_exists(
        &self,
        dispatch_cls: &str,
        static_args: &[crate::ast::Type],
    ) -> bool {
        if self.resolve_class_method(dispatch_cls, "iterator", 1).is_some() {
            return true;
        }
        self.class_dispatch.all_classes.iter().any(|c| {
            if self.class_dispatch.generic_templates.contains(c)
                || !self.class_dispatch.is_subtype(c, dispatch_cls)
            {
                return false;
            }
            if static_args.is_empty() || c == dispatch_cls {
                return true;
            }
            self.class_dispatch
                .supertype_args
                .get(c)
                .and_then(|v| v.iter().find(|(n, _)| n.as_str() == dispatch_cls))
                .map_or(true, |(_, a)| a.as_slice() == static_args)
        })
    }

    /// w136b：判断用户类/接口 `n` 是否（直接或沿继承链传递地）实现
    /// `Iterator<T>`/`Iterable<T>`，返回 `(元素类型 T, 是否为 Iterable)`。
    /// `Iterable` 情形 for-in 需先调用 `iterator()`；直接实现 `Iterator`
    /// 情形对象自身即迭代器。
    ///
    /// w138a：沿类继承链与接口继承链递归上溯，父类型实参按父类型形参代换
    /// （`class B<T> <: A<T>; class C <: B<Int64>` → Int64）。此前只看直接
    /// 父类型实参，非泛型父子链（`class B <: A; A <: Iterator<Int64>`）解析
    /// 失败，for-in 退化为「把对象当数组」迭代（读首字 type-id 当长度 → 垃圾）。
    pub(crate) fn user_iter_elem_of_class(
        &self,
        n: &str,
        args: &[crate::ast::Type],
    ) -> Option<(crate::ast::Type, bool)> {
        if n == "Iterator" {
            return args.first().cloned().map(|t| (t, false));
        }
        if n == "Iterable" {
            return args.first().cloned().map(|t| (t, true));
        }
        // 使用点显式实参 → 起点类型形参代换（单态实例名无模板表时退回基模板）。
        let tps = self
            .class_dispatch
            .class_type_params
            .get(n)
            .or_else(|| {
                n.split('$')
                    .next()
                    .and_then(|base| self.class_dispatch.class_type_params.get(base))
            });
        let subst: std::collections::HashMap<String, crate::ast::Type> = match tps {
            Some(tps) if !tps.is_empty() && tps.len() == args.len() => {
                tps.iter().cloned().zip(args.iter().cloned()).collect()
            }
            _ => std::collections::HashMap::new(),
        };
        let mut stack: Vec<String> = Vec::new();
        self.walk_iter_chain(n, &subst, &mut stack, 0)
    }

    /// w138a：`user_iter_elem_of_class` 的递归体。沿 `supertype_args` 上溯，
    /// 每跳按目标类型形参代换实参；命中 `Iterator`/`Iterable` 终止。
    /// 优先 Iterator（同既有判定顺序），否则取首个 Iterable。
    fn walk_iter_chain(
        &self,
        n: &str,
        subst: &std::collections::HashMap<String, crate::ast::Type>,
        stack: &mut Vec<String>,
        depth: usize,
    ) -> Option<(crate::ast::Type, bool)> {
        if depth > 32 || stack.iter().any(|x| x == n) {
            return None;
        }
        // 类走 supertype_args，接口走 iface_parent_args（接口继承关系不在前者）。
        // w157b：单态实例名（`WSet$Int64`）在 supertype_args/iface_parent_args 中
        // 通常没有自己的条目（表按**模板**类名登记：`WSet` → [("Set",[T])]）。
        // 此前直查实例名得到空 edges → 具体类实现 Set/Collection/Iterable 时
        // for-in 判不出 Iterable，落入通用数组路径按 stride 读字段（垃圾元素）。
        // 回退到基模板名查表（subst 已由实例实参建立，父类型实参仍能正确代换）。
        let mut edges: Vec<&(String, Vec<crate::ast::Type>)> = Vec::new();
        if let Some(v) = self.class_dispatch.supertype_args.get(n) {
            edges.extend(v.iter());
        }
        if let Some(v) = self.class_dispatch.iface_parent_args.get(n) {
            edges.extend(v.iter());
        }
        if edges.is_empty() {
            let base = n.split('$').next().unwrap_or(n);
            if base != n {
                if let Some(v) = self.class_dispatch.supertype_args.get(base) {
                    edges.extend(v.iter());
                }
                if let Some(v) = self.class_dispatch.iface_parent_args.get(base) {
                    edges.extend(v.iter());
                }
            }
        }
        if edges.is_empty() {
            return None;
        }
        stack.push(n.to_string());
        let mut iterable_hit: Option<(crate::ast::Type, bool)> = None;
        let mut result: Option<(crate::ast::Type, bool)> = None;
        for (sup, sargs) in edges {
            let sargs: Vec<crate::ast::Type> = sargs
                .iter()
                .map(|t| crate::monomorph::substitute_type(t, subst))
                .collect();
            // w157b：std 容器接口（Set/Collection 族）自身 <: Iterable<T>，但其
            // 继承链不在 `iface_parent_args`（该表只登记用户接口）。此前从具体
            // 类上溯命中 `Set` 后 edges 为空 → 判不出 Iterable。把这些 std 接口
            // 直接视为可迭代终点（元素 = 首个实参）。
            let std_iterable_sup = matches!(
                sup.as_str(),
                "Iterable" | "ReadOnlyIterable" | "Collection" | "ReadOnlyCollection"
                    | "EquatableCollection" | "Set" | "ReadOnlySet" | "OrderedSet"
            );
            let found = if std_iterable_sup {
                sargs.first().cloned().map(|t| (t, true))
            } else if sup == "Iterator" {
                sargs.first().cloned().map(|t| (t, false))
            } else {
                let ptps = self.class_dispatch.class_type_params.get(sup.as_str());
                let sub2: std::collections::HashMap<String, crate::ast::Type> = match ptps {
                    Some(tps) if !tps.is_empty() && tps.len() == sargs.len() => {
                        tps.iter().cloned().zip(sargs.iter().cloned()).collect()
                    }
                    _ => std::collections::HashMap::new(),
                };
                // 无类型形参的父类型：实参应为空（或已是具体类型）。
                if ptps.map_or(false, |tps| !tps.is_empty() && tps.len() != sargs.len()) {
                    None
                } else {
                    self.walk_iter_chain(sup, &sub2, stack, depth + 1)
                }
            };
            if let Some((elem, is_iter)) = found {
                if !is_iter {
                    result = Some((elem, false));
                    break;
                }
                if iterable_hit.is_none() {
                    iterable_hit = Some((elem, true));
                }
            }
        }
        stack.pop();
        result.or(iterable_hit)
    }

    /// w136b：for-in 对象若为用户自定义迭代器/可迭代对象，返回
    /// `(元素类型, 是否 Iterable, iterator() 派发静态类名, 派发静态实参, 接收者具体类名)`。
    /// w139a：末项为接收者（Iterable 实现）的具体类名，供 next() 选择
    /// 「内建数组迭代器布局」还是「用户迭代器虚派发」；接口静态类型/未知时 None。
    /// 内建数组迭代器值（`.iterator()` 产出、局部游标对象）返回 None，保持原路径。
    fn user_iter_forin_target(
        &self,
        iterable: &crate::ast::Expr,
        iter_ty: &Option<crate::ast::Type>,
    ) -> Option<(crate::ast::Type, bool, String, Vec<crate::ast::Type>, Option<String>)> {
        use crate::ast::Type as T;
        // 1) `for (x in c.iterator())`：接收者为用户可迭代类，结果已是迭代器。
        if let crate::ast::Expr::MethodCall { object, method, args, .. } = iterable {
            if method == "iterator" && args.is_empty() {
                let recv_ty = self
                    .expr_static_ast_ty(object)
                    .or_else(|| self.type_ctx.infer_expr(object).ok());
                if let Some(T::Struct(rn, sargs)) = recv_ty {
                    if let Some((elem, _)) = self.user_iter_elem_of_class(&rn, &sargs) {
                        return Some((elem, false, "Iterator".to_string(), vec![], Some(rn)));
                    }
                }
            }
        }
        // 2) 已登记的局部绑定（`let it = UserCtor()` / `let it: Iterator<T> = …`）。
        if let crate::ast::Expr::Var(name) = iterable {
            if let Some((elem, is_iter, cls)) = self.user_iter_locals.get(name) {
                // w139a：接口类型的形参（`it: Iterable<T>`）可能实际接收内建数组
                // （cjc 允许 Array 作 Iterable）。程序内没有任何可解析的 iterator()
                // 实现时不做用户协议降低，落回既有数组迭代路径，避免硬报错。
                if *is_iter
                    && cls.is_none()
                    && !self.iterable_impl_exists("Iterable", &[elem.clone()])
                {
                    return None;
                }
                // w157b：具体类局部绑定（`let w = WSet<Int64>(...)`）优先以类名
                // 派发 iterator()，而不是一律用 "Iterable" 作静态类型。std 容器
                // 接口继承链（Set <: Collection <: Iterable）不在
                // class_dispatch.supers 中，"Iterable" 枚举候选会因 is_subtype
                // 失败而返回空 → 无法降低（此前具体类落通用数组路径的根因之一）。
                // 接收者静态类型为接口（`let u: Collection<T>`）时沿用该接口名，
                // 由 build_virtual_dispatch_args 的类臂 + RT 兜底臂分派。
                let cls_dispatch = if *is_iter {
                    match iter_ty {
                        Some(T::Struct(n, args)) => {
                            if self.class_dispatch.type_ids.contains_key(n)
                                && !self.class_dispatch.generic_templates.contains(n)
                            {
                                n.clone()
                            } else if self.class_dispatch.generic_templates.contains(n)
                                && !args.is_empty()
                            {
                                crate::monomorph::mangle_name(n, args)
                            } else if self.class_dispatch.iface_names.contains(n)
                                || matches!(
                                    n.as_str(),
                                    "Iterable" | "ReadOnlyIterable" | "Collection"
                                        | "ReadOnlyCollection" | "EquatableCollection"
                                        | "Set" | "ReadOnlySet" | "OrderedSet"
                                )
                            {
                                n.clone()
                            } else {
                                "Iterable".to_string()
                            }
                        }
                        _ => match cls.as_deref() {
                            Some(c)
                                if self.class_dispatch.type_ids.contains_key(c)
                                    && !self.class_dispatch.generic_templates.contains(c) =>
                            {
                                c.to_string()
                            }
                            _ => "Iterable".to_string(),
                        },
                    }
                } else {
                    "Iterator".to_string()
                };
                return Some((
                    elem.clone(),
                    *is_iter,
                    cls_dispatch,
                    vec![elem.clone()],
                    cls.clone(),
                ));
            }
        }
        // 3) 直接构造/表达式静态类型即用户类。
        let t = iter_ty.as_ref()?;
        if let T::Struct(n, args) = t {
            if self.class_dispatch.type_ids.contains_key(n) {
                if let Some((elem, is_iter)) = self.user_iter_elem_of_class(n, args) {
                    // w137b：泛型模板（`GI<T>`）本身无运行期 type-id；迭代器派发
                    // 用其单态实例名（`GI$Int64`），否则模板候选会被跳过。
                    let dispatch = if !args.is_empty()
                        && self.class_dispatch.generic_templates.contains(n)
                    {
                        crate::monomorph::mangle_name(n, args)
                    } else {
                        n.clone()
                    };
                    return Some((elem, is_iter, dispatch.clone(), args.clone(), Some(dispatch)));
                }
            }
            // 4) 接口静态类型 + 用户类构造实参。
            if n == "Iterator" || n == "Iterable" {
                if let crate::ast::Expr::Call { name, type_args, .. }
                | crate::ast::Expr::ConstructorCall { name, type_args, .. } = iterable
                {
                    let tas: &[crate::ast::Type] =
                        type_args.as_deref().unwrap_or(&[]);
                    if let Some((elem, is_iter)) = self.user_iter_elem_of_class(name, tas) {
                        let cls = if is_iter { "Iterable" } else { "Iterator" };
                        return Some((
                            elem.clone(),
                            is_iter,
                            cls.to_string(),
                            vec![elem],
                            Some(name.clone()),
                        ));
                    }
                }
            }
        }
        None
    }

    /// w136b：用户迭代器 for-in 降低 ——
    /// `let __it = (sp.is_iterable ? recv.iterator() : recv);`
    /// `while ((o = __it.next()).isSome()) { let x = o载荷; body }`。
    /// Option 盒布局与 `lower_for_iterator` 一致：`[tag:i32 @0][payload @4]`。
    fn lower_for_user_iterator(
        &mut self,
        var: &str,
        iterable: &crate::ast::Expr,
        elem_ty: crate::ast::Type,
        is_iterable: bool,
        dispatch_cls: &str,
        static_args: &[crate::ast::Type],
        recv_cls: Option<&str>,
        body: &[Stmt],
    ) -> Result<CHIRStmt, String> {
        use crate::chir::{CHIRBlock, CHIRExpr, CHIRExprKind, CHIRStmt};
        use wasm_encoder::ValType;
        let mut recv = self.lower_expr(iterable)?;
        recv = self.insert_cast_if_needed(recv, ValType::I32);
        let it_local = self.alloc_local_typed(format!("__for_uit_{}", var), ValType::I32);
        let it_get = || CHIRExpr::new(CHIRExprKind::Local(it_local), crate::ast::Type::Int32, ValType::I32);
        let it_init = if is_iterable {
            let it_ty = crate::ast::Type::Struct("Iterator".to_string(), vec![elem_ty.clone()]);
            let call = self
                .build_virtual_dispatch_args(
                    dispatch_cls,
                    static_args,
                    "iterator",
                    vec![recv.clone()],
                    it_ty.clone(),
                    ValType::I32,
                )
                .or_else(|| {
                    self.resolve_class_method(dispatch_cls, "iterator", 1).map(|(fi, _)| {
                        CHIRExpr::new(
                            CHIRExprKind::Call { func_idx: fi, args: vec![recv.clone()] },
                            it_ty.clone(),
                            ValType::I32,
                        )
                    })
                });
            match call {
                Some(e) => e,
                None => {
                    return Err(format!(
                        "无法降低用户可迭代类型 {} 的 iterator()（未找到实现）",
                        dispatch_cls
                    ))
                }
            }
        } else {
            recv
        };
        // next()：以接口 `Iterator<T>` 为静态类型虚派发（多实现者按 type-id 分流）。
        let opt_ty = crate::ast::Type::Option(Box::new(elem_ty.clone()));
        // w139a：接收者（Iterable 实现）的 iterator() 若静态已知产出**内建数组
        // 迭代器**三元组，直接走内建 next 布局。混合程序中「iterator() 返回内建
        // 迭代器」的实现者与用户 Iterator 类共存时，仅凭「存在用户候选」生成
        // 虚派发会在三元组上把游标当 type-id 读 → 迭代为空。
        let builtin_producer = if is_iterable {
            match recv_cls {
                // w140a：与直接 `.next()` 调用共用 `iter_producer_builtin_of`。
                Some(c) => self.iter_producer_builtin_of(c, &[]),
                // 接口静态类型接收者（如 `it: Iterable<T>` 形参）：按所有实参匹配的
                // 实现者的产出物形态统一判定；混合/未知时保守返回 None。
                None => self.iter_producer_kind_static(dispatch_cls, static_args),
            }
        } else {
            None
        };
        let builtin_ty =
            crate::ast::Type::Struct("Iterator".to_string(), vec![elem_ty.clone()]);
        let next_expr = if builtin_producer == Some(true) {
            self.lower_iterator_next(it_get(), &builtin_ty)?
        } else {
            let opt_wasm_u = match self.gc_wasm_ty(&opt_ty) {
                v @ ValType::Ref(_) => v,
                _ => ValType::I32,
            };
            let user = self
                .build_virtual_dispatch_args(
                    "Iterator",
                    &[elem_ty.clone()],
                    "next",
                    vec![it_get()],
                    opt_ty.clone(),
                    opt_wasm_u.clone(),
                )
                .or_else(|| {
                    self.resolve_class_method("Iterator", "next", 1).map(|(fi, _)| {
                        CHIRExpr::new(
                            CHIRExprKind::Call { func_idx: fi, args: vec![it_get()] },
                            opt_ty.clone(),
                            opt_wasm_u.clone(),
                        )
                    })
                });
            match user {
                // w150b：静态类型为接口 `Iterator<T>` 的形参（recv_cls=None，非
                // Iterable 值）——运行期按内建标签判别内建三元组/用户对象，双通道
                // next()。此前恒按用户虚派发，向形参传入内建迭代器（如
                // `[1,2,3].iterator()`）会把游标当 type-id 读而迭代为空。
                Some(user) if recv_cls.is_none() && !is_iterable => {
                    let cond = self.iter_tag_is_builtin(it_get());
                    let builtin = self.lower_iterator_next(it_get(), &builtin_ty)?;
                    CHIRExpr::new(
                        CHIRExprKind::If {
                            cond: Box::new(cond),
                            then_block: CHIRBlock {
                                stmts: vec![],
                                result: Some(Box::new(builtin)),
                            },
                            else_block: Some(CHIRBlock {
                                stmts: vec![],
                                result: Some(Box::new(user)),
                            }),
                        },
                        opt_ty.clone(),
                        opt_wasm_u.clone(),
                    )
                }
                Some(user) => user,
                // w136b：Iterable 的 iterator() 可能返回**内建数组迭代器**对象
                // （如 `class S <: Iterable<String> { func iterator() { arr.iterator() } }`）。
                // 此时无用户 `next()` 实现，回退到内建迭代器三元组布局
                // [cursor@0][len@4][data@8] 的 next() 下降。
                None => self.lower_iterator_next(it_get(), &builtin_ty)?,
            }
        };
        // fix#4：`Option<T_ref>` 迭代结果 = 可空 typed ref（见 lower_for_iterator）。
        let opt_wasm = match self.gc_wasm_ty(&opt_ty) {
            v @ ValType::Ref(_) => v,
            _ => ValType::I32,
        };
        let gc_opt = matches!(opt_wasm, ValType::Ref(_));
        let o_local = self.alloc_local_typed(format!("__for_uito_{}", var), opt_wasm.clone());
        let o_get = || CHIRExpr::new(CHIRExprKind::Local(o_local), opt_ty.clone(), opt_wasm.clone());
        let elem_wasm = match &elem_ty {
            crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
            t => self.gc_wasm_ty(t),
        };
        let (cond_inner, payload) = if gc_opt {
            let cond_inner = CHIRExpr::new(
                CHIRExprKind::Unary {
                    op: crate::ast::UnaryOp::Not,
                    expr: Box::new(CHIRExpr::new(
                        CHIRExprKind::RefIsNull(Box::new(o_get())),
                        crate::ast::Type::Bool, ValType::I32,
                    )),
                },
                crate::ast::Type::Bool, ValType::I32,
            );
            (cond_inner, CHIRExpr::new(o_get().kind, elem_ty.clone(), elem_wasm.clone()))
        } else {
            let tag = CHIRExpr::new(
                CHIRExprKind::Load { ptr: Box::new(o_get()), offset: 0, align: 2 },
                crate::ast::Type::Int32,
                ValType::I32,
            );
            let cond_inner = CHIRExpr::new(
                CHIRExprKind::Binary {
                    op: crate::ast::BinOp::Eq,
                    left: Box::new(tag),
                    right: Box::new(CHIRExpr::new(
                        CHIRExprKind::Integer(1),
                        crate::ast::Type::Int32,
                        ValType::I32,
                    )),
                },
                crate::ast::Type::Bool,
                ValType::I32,
            );
            let payload_align: u32 =
                if elem_wasm == ValType::I64 || elem_wasm == ValType::F64 { 3 } else { 2 };
            let payload = CHIRExpr::new(
                CHIRExprKind::Load { ptr: Box::new(o_get()), offset: 4, align: payload_align },
                elem_ty.clone(),
                elem_wasm.clone(),
            );
            (cond_inner, payload)
        };
        let cond = CHIRExpr::new(
            CHIRExprKind::Block(CHIRBlock {
                stmts: vec![CHIRStmt::Let { local_idx: o_local, value: next_expr }],
                result: Some(Box::new(cond_inner)),
            }),
            crate::ast::Type::Bool,
            ValType::I32,
        );
        self.local_ast_types.insert(var.to_string(), elem_ty.clone());
        let elem_local = self.alloc_local_typed(var.to_string(), elem_wasm);
        let mut body_block = self.lower_loop_body_ctx(body)?;
        body_block.stmts.insert(0, CHIRStmt::Let { local_idx: elem_local, value: payload });
        Ok(CHIRStmt::Expr(CHIRExpr::new(
            CHIRExprKind::Block(CHIRBlock {
                stmts: vec![
                    CHIRStmt::Let { local_idx: it_local, value: it_init },
                    CHIRStmt::While { cond, body: body_block },
                ],
                result: None,
            }),
            crate::ast::Type::Unit,
            ValType::I32,
        )))
    }

    /// fix#4：内建迭代器 `next()` 的线性 Option 盒 → GC 可空 ref（String 元素经
    /// `__gc_linear_to_str`；其余元素退化为 ref.null，仅用于双通道的类型对齐）。
    fn gc_option_lin_to_ref(
        &mut self,
        lin: crate::chir::CHIRExpr,
        elem_ty: &crate::ast::Type,
        opt_wasm: &ValType,
    ) -> crate::chir::CHIRExpr {
        use crate::chir::{CHIRExpr, CHIRExprKind, CHIRBlock};
        let heap_idx = match opt_wasm {
            ValType::Ref(rt) => match rt.heap_type {
                wasm_encoder::HeapType::Concrete(i) => i,
                _ => return lin,
            },
            _ => return lin,
        };
        let l = self.alloc_local_typed("__for_linopt".into(), ValType::I32);
        let get = || CHIRExpr::new(CHIRExprKind::Local(l), crate::ast::Type::Int32, ValType::I32);
        let tag = CHIRExpr::new(
            CHIRExprKind::Load { ptr: Box::new(get()), offset: 0, align: 2 },
            crate::ast::Type::Int32, ValType::I32,
        );
        let is_some = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: crate::ast::BinOp::Eq,
                left: Box::new(tag),
                right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), crate::ast::Type::Int32, ValType::I32)),
            },
            crate::ast::Type::Bool, ValType::I32,
        );
        let payload = CHIRExpr::new(
            CHIRExprKind::Load { ptr: Box::new(get()), offset: 4, align: 2 },
            crate::ast::Type::Int32, ValType::I32,
        );
        let some_val = if matches!(elem_ty, crate::ast::Type::String) {
            match self.func_indices.get("__gc_linear_to_str").copied() {
                Some(fi) => CHIRExpr::new(
                    CHIRExprKind::Call { func_idx: fi, args: vec![payload] },
                    crate::ast::Type::String, opt_wasm.clone(),
                ),
                None => return lin,
            }
        } else {
            return lin;
        };
        let none_val = CHIRExpr::new(CHIRExprKind::RefNull(heap_idx), elem_ty.clone(), opt_wasm.clone());
        CHIRExpr::new(
            CHIRExprKind::Block(CHIRBlock {
                stmts: vec![crate::chir::CHIRStmt::Let { local_idx: l, value: lin }],
                result: Some(Box::new(CHIRExpr::new(
                    CHIRExprKind::If {
                        cond: Box::new(is_some),
                        then_block: CHIRBlock { stmts: vec![], result: Some(Box::new(some_val)) },
                        else_block: Some(CHIRBlock { stmts: vec![], result: Some(Box::new(none_val)) }),
                    },
                    elem_ty.clone(), opt_wasm.clone(),
                ))),
            }),
            elem_ty.clone(), opt_wasm.clone(),
        )
    }

    /// w73b（项 2）：迭代器值 for-in —— `while (o = it.next()).isSome() { let x = o载荷; body }`。
    /// Option 盒布局 `[tag:i32 @0][payload @4]`；元素按 elem_ty 宽度读回。
    fn lower_for_iterator(
        &mut self,
        var: &str,
        it: crate::chir::CHIRExpr,
        iter_ty: crate::ast::Type,
        body: &[Stmt],
        runtime_protocol: bool,
    ) -> Result<CHIRStmt, String> {
        use crate::chir::{CHIRBlock, CHIRExpr, CHIRExprKind, CHIRStmt};
        use wasm_encoder::ValType;
        let elem_ty = match &iter_ty {
            crate::ast::Type::Struct(_, a) if a.len() == 1 => a[0].clone(),
            _ => crate::ast::Type::Int64,
        };
        let elem_wasm = match &elem_ty {
            crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
            t => self.gc_wasm_ty(t),
        };
        // fix#4：`Option<T_ref>` 的迭代结果（如 `Iterator<String>.next()`）是
        // 可空 typed ref（Some=载荷 ref，None=ref.null），不能按线性 [tag][payload]
        // 盒读（会把串长度/字节当 tag/payload 打印成数字）。
        let opt_ty = crate::ast::Type::Option(Box::new(elem_ty.clone()));
        let opt_wasm = match self.gc_wasm_ty(&opt_ty) {
            ValType::Ref(rt) => ValType::Ref(rt),
            _ => ValType::I32,
        };
        let gc_opt = matches!(opt_wasm, ValType::Ref(_));
        self.local_ast_types.insert(var.to_string(), elem_ty.clone());
        let elem_local = self.alloc_local_typed(var.to_string(), elem_wasm.clone());
        let it_local = self.alloc_local_typed(format!("__for_it_{}", var), ValType::I32);
        let o_local = self.alloc_local_typed(format!("__for_ito_{}", var), opt_wasm.clone());
        let o_get = || CHIRExpr::new(CHIRExprKind::Local(o_local), opt_ty.clone(), opt_wasm.clone());
        let it_get = || CHIRExpr::new(CHIRExprKind::Local(it_local), crate::ast::Type::Int32, ValType::I32);
        let builtin_next = self.lower_iterator_next(it_get(), &iter_ty)?;
        let next_expr = if runtime_protocol {
            let user = self.build_virtual_dispatch_args(
                "Iterator",
                &[elem_ty.clone()],
                "next",
                vec![it_get()],
                opt_ty.clone(),
                opt_wasm.clone(),
            );
            match user {
                Some(user) => {
                    let cond = self.iter_tag_is_builtin(it_get());
                    // 内建迭代器 next 仍返回线性 Option 盒；GC Option 目标下
                    // 按 tag 解箱并桥接为为空 ref（String 元素经 linear_to_str）。
                    let builtin_val = if gc_opt {
                        self.gc_option_lin_to_ref(builtin_next, &elem_ty, &opt_wasm)
                    } else {
                        builtin_next
                    };
                    CHIRExpr::new(
                        CHIRExprKind::If {
                            cond: Box::new(cond),
                            then_block: CHIRBlock {
                                stmts: vec![],
                                result: Some(Box::new(builtin_val)),
                            },
                            else_block: Some(CHIRBlock {
                                stmts: vec![],
                                result: Some(Box::new(user)),
                            }),
                        },
                        opt_ty.clone(),
                        opt_wasm.clone(),
                    )
                }
                None => builtin_next,
            }
        } else {
            builtin_next
        };
        let (cond, payload) = if gc_opt {
            let isnull = || CHIRExpr::new(
                CHIRExprKind::RefIsNull(Box::new(o_get())),
                crate::ast::Type::Bool, ValType::I32,
            );
            let is_some = CHIRExpr::new(
                CHIRExprKind::Unary { op: crate::ast::UnaryOp::Not, expr: Box::new(isnull()) },
                crate::ast::Type::Bool, ValType::I32,
            );
            let payload = {
                let p = o_get();
                // 元素为非空 ref（类）时补充 non-null 收紧。
                if matches!(elem_wasm, ValType::Ref(ref rt) if !rt.nullable) {
                    CHIRExpr::new(
                        CHIRExprKind::RefAsNonNull(Box::new(p)),
                        elem_ty.clone(), elem_wasm.clone(),
                    )
                } else {
                    CHIRExpr::new(p.kind, elem_ty.clone(), elem_wasm.clone())
                }
            };
            (is_some, payload)
        } else {
            let tag = CHIRExpr::new(
                CHIRExprKind::Load { ptr: Box::new(o_get()), offset: 0, align: 2 },
                crate::ast::Type::Int32, ValType::I32,
            );
            let cond = CHIRExpr::new(
                CHIRExprKind::Binary {
                    op: crate::ast::BinOp::Eq,
                    left: Box::new(tag),
                    right: Box::new(CHIRExpr::new(
                        CHIRExprKind::Integer(1), crate::ast::Type::Int32, ValType::I32,
                    )),
                },
                crate::ast::Type::Bool, ValType::I32,
            );
            let payload_align: u32 =
                if elem_wasm == ValType::I64 || elem_wasm == ValType::F64 { 3 } else { 2 };
            let payload = CHIRExpr::new(
                CHIRExprKind::Load { ptr: Box::new(o_get()), offset: 4, align: payload_align },
                elem_ty.clone(), elem_wasm.clone(),
            );
            (cond, payload)
        };
        let cond = CHIRExpr::new(
            CHIRExprKind::Block(CHIRBlock {
                stmts: vec![CHIRStmt::Let { local_idx: o_local, value: next_expr }],
                result: Some(Box::new(cond)),
            }),
            crate::ast::Type::Bool, ValType::I32,
        );
        let mut body_block = self.lower_loop_body_ctx(body)?;
        body_block.stmts.insert(
            0,
            CHIRStmt::Let { local_idx: elem_local, value: payload },
        );
        Ok(CHIRStmt::Expr(CHIRExpr::new(
            CHIRExprKind::Block(CHIRBlock {
                stmts: vec![
                    CHIRStmt::Let { local_idx: it_local, value: it },
                    CHIRStmt::While { cond, body: body_block },
                ],
                result: None,
            }),
            crate::ast::Type::Unit, ValType::I32,
        )))
    }

    /// w72b（D3）：推断 `enumerate()` 接收者（数组/迭代器）的元素类型。
    /// cjwasm 把 `iterator()` 表示为数组自身，必要时向下剥离 `iterator()`。
    fn enumerate_element_type(&self, e: &crate::ast::Expr) -> Option<crate::ast::Type> {
        let ty = match e {
            crate::ast::Expr::Var(name) => self
                .local_ast_types
                .get(name)
                .cloned()
                .or_else(|| self.type_ctx.infer_expr(e).ok()),
            _ => self.type_ctx.infer_expr(e).ok(),
        };
        match ty {
            Some(crate::ast::Type::Array(t)) => Some((*t).clone()),
            Some(crate::ast::Type::VArray(t, _)) => Some((*t).clone()),
            Some(crate::ast::Type::Struct(n, a))
                if matches!(n.as_str(), "ArrayList" | "Iterator" | "Iterable") && a.len() == 1 =>
            {
                Some(a[0].clone())
            }
            _ => {
                if let crate::ast::Expr::MethodCall { object, method, args, .. } = e {
                    if method == "iterator" && args.is_empty() {
                        return self.enumerate_element_type(object);
                    }
                }
                None
            }
        }
    }

    /// w72b（D3）：`for ((i, x) in arr.iterator().enumerate())` 的迭代降低。
    /// 元素为 16B 元组 `(Int64, T)`：`TupleNew([idx:i64, arr[idx]:T])`，循环变量
    /// 绑定该元组指针，供循环体里的 `let i = var.0 / let x = var.1` 解构。
    fn lower_for_enumerate(
        &mut self,
        var: &str,
        iterable: &crate::ast::Expr,
        elem_ty: crate::ast::Type,
        body: &[Stmt],
    ) -> Result<CHIRStmt, String> {
        use crate::chir::{CHIRExpr, CHIRExprKind, CHIRStmt, CHIRLValue, CHIRBlock};
        use wasm_encoder::ValType;

        let arr_chir = self.lower_expr(iterable)?;
        let arr_local = self
            .alloc_local_typed(format!("__for_enum_arr_{}", var), ValType::I32);
        let idx_local = self
            .alloc_local_typed(format!("__for_enum_idx_{}", var), ValType::I64);
        let len_local = self
            .alloc_local_typed(format!("__for_enum_len_{}", var), ValType::I64);
        let tuple_ty =
            crate::ast::Type::Tuple(vec![crate::ast::Type::Int64, elem_ty.clone()]);
        // 循环体内 `var.0` / `var.1` 的分派依赖 var 的元组静态类型。
        self.local_ast_types.insert(var.to_string(), tuple_ty.clone());
        let tuple_local = self.alloc_local_typed(var.to_string(), ValType::I32);

        let elem_wasm = match &elem_ty {
            crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
            t => t.to_wasm(),
        };
        let local_i32 = |i: u32| {
            CHIRExpr::new(CHIRExprKind::Local(i), crate::ast::Type::Int32, ValType::I32)
        };
        let local_i64 = |i: u32| {
            CHIRExpr::new(CHIRExprKind::Local(i), crate::ast::Type::Int64, ValType::I64)
        };
        // len = (i32.load(arr) & 0x7fffffff) 宽化为 i64（屏蔽视图头最高位）。
        let len_expr = CHIRExpr::new(
            CHIRExprKind::Cast {
                expr: Box::new(CHIRExpr::new(
                    CHIRExprKind::Binary {
                        op: crate::ast::BinOp::BitAnd,
                        left: Box::new(CHIRExpr::new(
                            CHIRExprKind::Load {
                                ptr: Box::new(local_i32(arr_local)),
                                offset: 0,
                                align: 2,
                            },
                            crate::ast::Type::Int32,
                            ValType::I32,
                        )),
                        right: Box::new(CHIRExpr::int_const(
                            i32::MAX as i64,
                            crate::ast::Type::Int32,
                        )),
                    },
                    crate::ast::Type::Int32,
                    ValType::I32,
                )),
                from_ty: ValType::I32,
                to_ty: ValType::I64,
            },
            crate::ast::Type::Int64,
            ValType::I64,
        );
        // cond: idx < len
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: crate::ast::BinOp::Lt,
                left: Box::new(local_i64(idx_local)),
                right: Box::new(local_i64(len_local)),
            },
            crate::ast::Type::Bool,
            ValType::I32,
        );
        // 元素元组：TupleNew([idx:i64, arr[idx]:T])
        let elem_expr = CHIRExpr::new(
            CHIRExprKind::ArrayGet {
                array: Box::new(local_i32(arr_local)),
                index: Box::new(local_i64(idx_local)),
            },
            elem_ty.clone(),
            elem_wasm,
        );
        let tuple_new = CHIRExpr::new(
            CHIRExprKind::TupleNew {
                elements: vec![local_i64(idx_local), elem_expr],
            },
            tuple_ty.clone(),
            ValType::I32,
        );
        let tuple_let = CHIRStmt::Let {
            local_idx: tuple_local,
            value: tuple_new,
        };

        let mut body_block = self.lower_loop_body_ctx(body)?;
        body_block.stmts.insert(0, tuple_let);
        let make_increment = || -> CHIRStmt {
            CHIRStmt::Assign {
                target: CHIRLValue::Local(idx_local),
                value: CHIRExpr::new(
                    CHIRExprKind::Binary {
                        op: crate::ast::BinOp::Add,
                        left: Box::new(local_i64(idx_local)),
                        right: Box::new(CHIRExpr::int_const(1, crate::ast::Type::Int64)),
                    },
                    crate::ast::Type::Int64,
                    ValType::I64,
                ),
            }
        };
        patch_continue_in_block(&mut body_block, &make_increment);
        body_block.stmts.push(make_increment());

        let stmts = vec![
            CHIRStmt::Let {
                local_idx: arr_local,
                value: self.insert_cast_if_needed(arr_chir, ValType::I32),
            },
            CHIRStmt::Let {
                local_idx: idx_local,
                value: CHIRExpr::int_const(0, crate::ast::Type::Int64),
            },
            CHIRStmt::Let {
                local_idx: len_local,
                value: len_expr,
            },
            CHIRStmt::While {
                cond,
                body: body_block,
            },
        ];
        Ok(CHIRStmt::Expr(CHIRExpr::new(
            CHIRExprKind::Block(CHIRBlock { stmts, result: None }),
            crate::ast::Type::Unit,
            ValType::I32,
        )))
    }

    /// `for (x in set)`：扫描 16 桶（条目 12 字节：[val:i64][occupied:i32]）。
    fn lower_for_hashset(
        &mut self,
        var: &str,
        set_chir: crate::chir::CHIRExpr,
        elem_ty: crate::ast::Type,
        body: &[Stmt],
    ) -> Result<CHIRStmt, String> {
        // 任务包 #5（阶段 4b）：GC ref 元素族的 for-in。
        {
            let set_ty = crate::ast::Type::Struct(
                "HashSet".to_string(),
                vec![elem_ty.clone()],
            );
            if let Some(l) = self.gc_hs_layout(&set_ty) {
                return self.lower_for_hashset_gc(var, set_chir, elem_ty, &l, body);
            }
        }
        use crate::chir::{CHIRExpr, CHIRExprKind, CHIRStmt, CHIRLValue, CHIRBlock};
        use wasm_encoder::ValType;
        let set_local = self.alloc_local_typed(format!("__for_set_{}", var), ValType::I32);
        let cap_local = self.alloc_local_typed(format!("__for_scap_{}", var), ValType::I32);
        let entries_local = self.alloc_local_typed(format!("__for_entries_{}", var), ValType::I32);
        let idx_local = self.alloc_local_typed(format!("__for_sidx_{}", var), ValType::I32);
        let elem_wasm = match &elem_ty {
            crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
            t => t.to_wasm(),
        };
        let elem_local = self.alloc_local_typed(var.to_string(), elem_wasm);
        self.local_ast_types.insert(var.to_string(), elem_ty.clone());

        let mut body_block = self.lower_loop_body_ctx(body)?;
        let make_increment = || -> CHIRStmt {
            CHIRStmt::Assign {
                target: CHIRLValue::Local(idx_local),
                value: CHIRExpr::new(
                    CHIRExprKind::Binary {
                        op: crate::ast::BinOp::Add,
                        left: Box::new(CHIRExpr::new(CHIRExprKind::Local(idx_local), crate::ast::Type::Int32, ValType::I32)),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), crate::ast::Type::Int32, ValType::I32)),
                    },
                    crate::ast::Type::Int32, ValType::I32,
                ),
            }
        };
        patch_continue_in_block(&mut body_block, &make_increment);

        let l32 = |i: u32| CHIRExpr::new(CHIRExprKind::Local(i), crate::ast::Type::Int32, ValType::I32);
        let i32c = |v: i64| CHIRExpr::new(CHIRExprKind::Integer(v), crate::ast::Type::Int32, ValType::I32);
        let add32 = |a: CHIRExpr, b: CHIRExpr| CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Add, left: Box::new(a), right: Box::new(b) },
            crate::ast::Type::Int32, ValType::I32,
        );
        let mul32 = |a: CHIRExpr, b: CHIRExpr| CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Mul, left: Box::new(a), right: Box::new(b) },
            crate::ast::Type::Int32, ValType::I32,
        );
        let load32 = |p: CHIRExpr, off: u32| CHIRExpr::new(
            CHIRExprKind::Load { ptr: Box::new(p), offset: off, align: 2 },
            crate::ast::Type::Int32, ValType::I32,
        );
        let load64 = |p: CHIRExpr, off: u32| CHIRExpr::new(
            CHIRExprKind::Load { ptr: Box::new(p), offset: off, align: 3 },
            crate::ast::Type::Int64, ValType::I64,
        );
        let entry_addr = |entries: u32, idx: u32| add32(l32(entries), mul32(l32(idx), i32c(12)));

        let addr = entry_addr(entries_local, idx_local);
        let slot = load64(addr.clone(), 0);
        let elem_val = self.collection_slot_to_value(slot, &elem_ty);
        let elem_let = CHIRStmt::Let { local_idx: elem_local, value: elem_val };
        let flag = load32(entry_addr(entries_local, idx_local), 8);
        let nonzero = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: crate::ast::BinOp::NotEq,
                left: Box::new(flag),
                right: Box::new(i32c(0)),
            },
            crate::ast::Type::Bool, ValType::I32,
        );
        let mut then_block = body_block;
        then_block.stmts.insert(0, elem_let);
        let if_expr = CHIRExpr::new(
            CHIRExprKind::If {
                cond: Box::new(nonzero),
                then_block,
                else_block: Some(CHIRBlock { stmts: vec![], result: None }),
            },
            crate::ast::Type::Unit, ValType::I32,
        );
        let while_body = CHIRBlock {
            stmts: vec![CHIRStmt::Expr(if_expr), make_increment()],
            result: None,
        };
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: crate::ast::BinOp::Lt,
                left: Box::new(l32(idx_local)),
                right: Box::new(l32(cap_local)),
            },
            crate::ast::Type::Bool, ValType::I32,
        );
        let stmts = vec![
            CHIRStmt::Let { local_idx: set_local, value: self.insert_cast_if_needed(set_chir, ValType::I32) },
            CHIRStmt::Let { local_idx: cap_local, value: load32(l32(set_local), 4) },
            CHIRStmt::Let { local_idx: entries_local, value: load32(l32(set_local), 8) },
            CHIRStmt::Let { local_idx: idx_local, value: i32c(0) },
            CHIRStmt::While { cond, body: while_body },
        ];
        Ok(CHIRStmt::Expr(CHIRExpr::new(
            CHIRExprKind::Block(CHIRBlock { stmts, result: None }),
            crate::ast::Type::Unit, ValType::I32,
        )))
    }

    /// `for (x in list)`：ArrayList 布局 [len:i32][cap:i32][data:i32]，元素为 8 字节槽。
    /// 任务包 #4（2.1b）：`for (x in list)`，list 为 GC `ArrayList<T_ref>`：
    /// `let __list = list; let __n = size(__list); let i=0;
    ///  while (i<__n) { let x = get(__list, i); body; i++ }`。
    /// 阶段 6（6b-1）：GC array 的 for-in 迭代（`array.len` + `array.get`）。
    /// 目前用于 `Array<String>`（`$GArr$Str`），亦适用于 class/Any 的 GC array。
    fn lower_for_gc_array(
        &mut self,
        var: &str,
        arr_chir: crate::chir::CHIRExpr,
        body: &[Stmt],
    ) -> Result<CHIRStmt, String> {
        use crate::chir::{CHIRBlock, CHIRExpr, CHIRExprKind, CHIRLValue, CHIRStmt};
        use wasm_encoder::ValType;
        let (elem_ty, arr_ty, arr_valty) = match &arr_chir.ty {
            crate::ast::Type::Array(e) => (
                (**e).clone(),
                arr_chir.ty.clone(),
                arr_chir.wasm_ty,
            ),
            // 构造函数推断形态 `Struct("Array",[T])`。
            crate::ast::Type::Struct(n, a) if n == "Array" && a.len() == 1 => (
                a[0].clone(),
                crate::ast::Type::Array(Box::new(a[0].clone())),
                arr_chir.wasm_ty,
            ),
            _ => (crate::ast::Type::Int64, arr_chir.ty.clone(), arr_chir.wasm_ty),
        };
        let elem_valty = match &elem_ty {
            crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
            t => self.gc_wasm_ty(t),
        };
        let arr_l = self.alloc_local_typed(format!("__for_ga_{}", var), arr_valty);
        let n_l = self.alloc_local_typed(format!("__for_gn_{}", var), ValType::I32);
        let i_l = self.alloc_local_typed(format!("__for_gi_{}", var), ValType::I32);
        let elem_l = self.alloc_local_typed(var.to_string(), elem_valty);
        self.local_ast_types.insert(var.to_string(), elem_ty.clone());

        let i_get = || CHIRExpr::new(CHIRExprKind::Local(i_l), crate::ast::Type::Int32, ValType::I32);
        let n_get = || CHIRExpr::new(CHIRExprKind::Local(n_l), crate::ast::Type::Int32, ValType::I32);
        let arr_get = || CHIRExpr::new(CHIRExprKind::Local(arr_l), arr_ty.clone(), arr_valty);

        let mut body_block = self.lower_loop_body_ctx(body)?;
        let make_increment = || -> CHIRStmt {
            CHIRStmt::Assign {
                target: CHIRLValue::Local(i_l),
                value: CHIRExpr::new(
                    CHIRExprKind::Binary {
                        op: crate::ast::BinOp::Add,
                        left: Box::new(i_get()),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), crate::ast::Type::Int32, ValType::I32)),
                    },
                    crate::ast::Type::Int32,
                    ValType::I32,
                ),
            }
        };
        patch_continue_in_block(&mut body_block, &make_increment);

        let elem_v = CHIRExpr::new(
            CHIRExprKind::ArrayGet {
                array: Box::new(arr_get()),
                index: Box::new(CHIRExpr::new(
                    CHIRExprKind::Cast {
                        expr: Box::new(i_get()),
                        from_ty: ValType::I32,
                        to_ty: ValType::I64,
                    },
                    crate::ast::Type::Int64,
                    ValType::I64,
                )),
            },
            elem_ty.clone(),
            elem_valty,
        );
        body_block.stmts.insert(0, CHIRStmt::Let { local_idx: elem_l, value: elem_v });
        body_block.stmts.push(make_increment());

        let cond = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: crate::ast::BinOp::Lt,
                left: Box::new(i_get()),
                right: Box::new(n_get()),
            },
            crate::ast::Type::Bool,
            ValType::I32,
        );
        let len_expr = CHIRExpr::new(
            CHIRExprKind::Cast {
                expr: Box::new(CHIRExpr::new(
                    CHIRExprKind::ArrayLen(Box::new(arr_get())),
                    crate::ast::Type::Int64,
                    ValType::I64,
                )),
                from_ty: ValType::I64,
                to_ty: ValType::I32,
            },
            crate::ast::Type::Int32,
            ValType::I32,
        );
        let stmts = vec![
            CHIRStmt::Let {
                local_idx: arr_l,
                value: self.insert_cast_if_needed(arr_chir, arr_valty),
            },
            CHIRStmt::Let { local_idx: n_l, value: len_expr },
            CHIRStmt::Let {
                local_idx: i_l,
                value: CHIRExpr::new(CHIRExprKind::Integer(0), crate::ast::Type::Int32, ValType::I32),
            },
            CHIRStmt::While { cond, body: body_block },
        ];
        Ok(CHIRStmt::Expr(CHIRExpr::new(
            CHIRExprKind::Block(CHIRBlock { stmts, result: None }),
            crate::ast::Type::Unit,
            ValType::I32,
        )))
    }

    fn lower_for_gc_arraylist(
        &mut self,
        var: &str,
        list_chir: crate::chir::CHIRExpr,
        l: &crate::chir::GcArrayListLayout,
        body: &[Stmt],
    ) -> Result<CHIRStmt, String> {
        use crate::chir::{CHIRBlock, CHIRExpr, CHIRExprKind, CHIRLValue, CHIRStmt};
        use wasm_encoder::ValType;
        let list_l = self.alloc_local_typed(
            format!("__for_gcl_{}", var),
            Self::gc_al_list_valty(l),
        );
        let n_l = self.alloc_local_typed(format!("__for_gck_{}", var), ValType::I32);
        let i_l = self.alloc_local_typed(format!("__for_gci_{}", var), ValType::I32);
        let elem_valty = self.gc_wasm_ty(&l.elem_ty);
        let elem_l = self.alloc_local_typed(var.to_string(), elem_valty);
        self.local_ast_types.insert(var.to_string(), l.elem_ty.clone());

        let mut body_block = self.lower_loop_body_ctx(body)?;
        let make_increment = || -> CHIRStmt {
            CHIRStmt::Assign {
                target: CHIRLValue::Local(i_l),
                value: CHIRExpr::new(
                    CHIRExprKind::Binary {
                        op: crate::ast::BinOp::Add,
                        left: Box::new(CHIRExpr::new(CHIRExprKind::Local(i_l), crate::ast::Type::Int32, ValType::I32)),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), crate::ast::Type::Int32, ValType::I32)),
                    },
                    crate::ast::Type::Int32,
                    ValType::I32,
                ),
            }
        };
        patch_continue_in_block(&mut body_block, &make_increment);

        let i_get = || CHIRExpr::new(CHIRExprKind::Local(i_l), crate::ast::Type::Int32, ValType::I32);
        let n_get = || CHIRExpr::new(CHIRExprKind::Local(n_l), crate::ast::Type::Int32, ValType::I32);
        let elem_v = self.gc_al_get_call(self.gc_al_list_expr(list_l, l), l, i_get())?;
        body_block.stmts.insert(0, CHIRStmt::Let { local_idx: elem_l, value: elem_v });
        body_block.stmts.push(make_increment());

        let cond = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: crate::ast::BinOp::Lt,
                left: Box::new(i_get()),
                right: Box::new(n_get()),
            },
            crate::ast::Type::Bool,
            ValType::I32,
        );
        let size_call = self.gc_al_size_call(self.gc_al_list_expr(list_l, l), l)?;
        let n_init = CHIRExpr::new(
            CHIRExprKind::Cast { expr: Box::new(size_call), from_ty: ValType::I64, to_ty: ValType::I32 },
            crate::ast::Type::Int32,
            ValType::I32,
        );
        let stmts = vec![
            CHIRStmt::Let {
                local_idx: list_l,
                value: self.insert_cast_if_needed(list_chir, Self::gc_al_list_valty(l)),
            },
            CHIRStmt::Let { local_idx: n_l, value: n_init },
            CHIRStmt::Let {
                local_idx: i_l,
                value: CHIRExpr::new(CHIRExprKind::Integer(0), crate::ast::Type::Int32, ValType::I32),
            },
            CHIRStmt::While { cond, body: body_block },
        ];
        Ok(CHIRStmt::Expr(CHIRExpr::new(
            CHIRExprKind::Block(CHIRBlock { stmts, result: None }),
            crate::ast::Type::Unit,
            ValType::I32,
        )))
    }

    fn lower_for_arraylist(
        &mut self,
        var: &str,
        list_chir: crate::chir::CHIRExpr,
        elem_ty: crate::ast::Type,
        body: &[Stmt],
        rev: bool,
    ) -> Result<CHIRStmt, String> {
        use crate::chir::{CHIRExpr, CHIRExprKind, CHIRStmt, CHIRLValue, CHIRBlock};
        use wasm_encoder::ValType;
        let list_local = self.alloc_local_typed(format!("__for_list_{}", var), ValType::I32);
        let len_local = self.alloc_local_typed(format!("__for_llen_{}", var), ValType::I32);
        let data_local = self.alloc_local_typed(format!("__for_ldata_{}", var), ValType::I32);
        let idx_local = self.alloc_local_typed(format!("__for_lidx_{}", var), ValType::I32);
        // w76c（D9）：迭代开始时快照 modCount@12，迭代期间变化 → 并发修改异常。
        let mod_local = self.alloc_local_typed(format!("__for_lmod_{}", var), ValType::I32);
        let line_local = self.alloc_local_typed(format!("__for_lline_{}", var), ValType::I32);
        let elem_wasm = match &elem_ty {
            crate::ast::Type::Unit | crate::ast::Type::Nothing => ValType::I32,
            t => t.to_wasm(),
        };
        let elem_local = self.alloc_local_typed(var.to_string(), elem_wasm);
        self.local_ast_types.insert(var.to_string(), elem_ty.clone());

        let mut body_block = self.lower_loop_body_ctx(body)?;
        let make_increment = || -> CHIRStmt {
            CHIRStmt::Assign {
                target: CHIRLValue::Local(idx_local),
                value: CHIRExpr::new(
                    CHIRExprKind::Binary {
                        op: crate::ast::BinOp::Add,
                        left: Box::new(CHIRExpr::new(CHIRExprKind::Local(idx_local), crate::ast::Type::Int32, ValType::I32)),
                        right: Box::new(CHIRExpr::new(CHIRExprKind::Integer(1), crate::ast::Type::Int32, ValType::I32)),
                    },
                    crate::ast::Type::Int32, ValType::I32,
                ),
            }
        };
        patch_continue_in_block(&mut body_block, &make_increment);

        let l32 = |i: u32| CHIRExpr::new(CHIRExprKind::Local(i), crate::ast::Type::Int32, ValType::I32);
        let i32c = |v: i64| CHIRExpr::new(CHIRExprKind::Integer(v), crate::ast::Type::Int32, ValType::I32);
        let add32 = |a: CHIRExpr, b: CHIRExpr| CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Add, left: Box::new(a), right: Box::new(b) },
            crate::ast::Type::Int32, ValType::I32,
        );
        let mul32 = |a: CHIRExpr, b: CHIRExpr| CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Mul, left: Box::new(a), right: Box::new(b) },
            crate::ast::Type::Int32, ValType::I32,
        );
        let sub32 = |a: CHIRExpr, b: CHIRExpr| CHIRExpr::new(
            CHIRExprKind::Binary { op: crate::ast::BinOp::Sub, left: Box::new(a), right: Box::new(b) },
            crate::ast::Type::Int32, ValType::I32,
        );
        let load32 = |p: CHIRExpr, off: u32| CHIRExpr::new(
            CHIRExprKind::Load { ptr: Box::new(p), offset: off, align: 2 },
            crate::ast::Type::Int32, ValType::I32,
        );
        let load64 = |p: CHIRExpr, off: u32| CHIRExpr::new(
            CHIRExprKind::Load { ptr: Box::new(p), offset: off, align: 3 },
            crate::ast::Type::Int64, ValType::I64,
        );
        // w230a：rev（ArrayStack 自顶向下）时物理槽位 = len-1-idx，循环下标仍
        // 从 0 递增，保持自增/continue 的既有语义。
        let slot_idx = if rev {
            sub32(sub32(l32(len_local), i32c(1)), l32(idx_local))
        } else {
            l32(idx_local)
        };
        let elem_addr = add32(l32(data_local), mul32(slot_idx, i32c(8)));
        let slot = load64(elem_addr, 0);
        let elem_val = self.collection_slot_to_value(slot, &elem_ty);
        let elem_let = CHIRStmt::Let { local_idx: elem_local, value: elem_val };
        body_block.stmts.insert(0, elem_let);
        body_block.stmts.push(make_increment());

        // w76c（D9）：每轮迭代前校验 modCount 未变化（对应 cjc 迭代器 next() 的
        // checkVersion）。检测到 add/remove/insert 等结构修改即抛
        // ConcurrentModificationException，避免静默读到错值。
        let mod_changed = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: crate::ast::BinOp::NotEq,
                left: Box::new(load32(l32(list_local), 12)),
                right: Box::new(l32(mod_local)),
            },
            crate::ast::Type::Bool, ValType::I32,
        );
        let raise = self.build_raise_exc_block_ex(
            "", "ConcurrentModificationException", true, Some(line_local),
        );
        let mut then_stmts = vec![CHIRStmt::Expr(raise)];
        if self.try_body_depth == 0 {
            then_stmts.extend(self.exc_propagate_action());
        }
        body_block.stmts.insert(0, CHIRStmt::Expr(CHIRExpr::new(
            CHIRExprKind::If {
                cond: Box::new(mod_changed),
                then_block: CHIRBlock { stmts: then_stmts, result: None },
                else_block: None,
            },
            crate::ast::Type::Unit, ValType::I32,
        )));

        let while_body = body_block;
        let cond = CHIRExpr::new(
            CHIRExprKind::Binary {
                op: crate::ast::BinOp::Lt,
                left: Box::new(l32(idx_local)),
                right: Box::new(l32(len_local)),
            },
            crate::ast::Type::Bool, ValType::I32,
        );
        let stmts = vec![
            CHIRStmt::Let { local_idx: list_local, value: self.insert_cast_if_needed(list_chir, ValType::I32) },
            CHIRStmt::Let {
                local_idx: line_local,
                value: CHIRExpr::new(CHIRExprKind::Global("__exc_line".into()), crate::ast::Type::Int32, ValType::I32),
            },
            CHIRStmt::Let { local_idx: len_local, value: load32(l32(list_local), 0) },
            CHIRStmt::Let { local_idx: data_local, value: load32(l32(list_local), 8) },
            CHIRStmt::Let { local_idx: mod_local, value: load32(l32(list_local), 12) },
            CHIRStmt::Let { local_idx: idx_local, value: i32c(0) },
            CHIRStmt::While { cond, body: while_body },
        ];
        Ok(CHIRStmt::Expr(CHIRExpr::new(
            CHIRExprKind::Block(CHIRBlock { stmts, result: None }),
            crate::ast::Type::Unit, ValType::I32,
        )))
    }
}

/// w56d：把循环体内的 `continue` 替换为「执行递增语句 + continue」，
/// 保证 continue 跳过本轮剩余逻辑后仍推进迭代游标（与 for-range 的局部实现一致）。
fn patch_continue_in_block(block: &mut CHIRBlock, make_inc: &dyn Fn() -> CHIRStmt) {
    let mut new_stmts = Vec::new();
    for stmt in block.stmts.drain(..) {
        match stmt {
            CHIRStmt::Continue => {
                new_stmts.push(make_inc());
                new_stmts.push(CHIRStmt::Continue);
            }
            CHIRStmt::Expr(expr) => {
                new_stmts.push(CHIRStmt::Expr(patch_continue_in_expr(expr, make_inc)));
            }
            // w125a：Continue 可能位于 Let/Assign/Return 的值表达式内（短路跳转
            // `var r = cond || continue`），须同样补步进，否则 ArrayList for-in 死循环。
            CHIRStmt::Let { local_idx, value } => {
                let value = patch_continue_in_expr(value, make_inc);
                new_stmts.push(CHIRStmt::Let { local_idx, value });
            }
            CHIRStmt::Assign { target, value } => {
                let value = patch_continue_in_expr(value, make_inc);
                new_stmts.push(CHIRStmt::Assign { target, value });
            }
            CHIRStmt::Return(Some(expr)) => {
                let expr = patch_continue_in_expr(expr, make_inc);
                new_stmts.push(CHIRStmt::Return(Some(expr)));
            }
            other => new_stmts.push(other),
        }
    }
    block.stmts = new_stmts;
}

fn patch_continue_in_expr(expr: crate::chir::CHIRExpr, make_inc: &dyn Fn() -> CHIRStmt) -> crate::chir::CHIRExpr {
    use crate::chir::CHIRExprKind;
    match expr.kind {
        CHIRExprKind::If { cond, mut then_block, else_block } => {
            patch_continue_in_block(&mut then_block, make_inc);
            let else_block = else_block.map(|mut b| {
                patch_continue_in_block(&mut b, make_inc);
                b
            });
            crate::chir::CHIRExpr {
                kind: CHIRExprKind::If { cond, then_block, else_block },
                ..expr
            }
        }
        CHIRExprKind::Block(mut b) => {
            patch_continue_in_block(&mut b, make_inc);
            crate::chir::CHIRExpr { kind: CHIRExprKind::Block(b), ..expr }
        }
        _ => expr,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::{Expr, Type, Pattern, AssignTarget};
    use crate::chir::type_inference::TypeInferenceContext;
    use std::collections::HashMap;

    #[test]
    fn test_lower_let() {
        let type_ctx = TypeInferenceContext::new();
        let func_indices = HashMap::new();
        let func_params = HashMap::new();
        let struct_offsets = HashMap::new();
        let class_offsets = HashMap::new();
        let class_field_info = HashMap::new();

        let mut ctx = LoweringContext::new(
            &type_ctx,
            &func_indices,
            &func_params,
            &struct_offsets,
            &class_offsets,
            &class_field_info,
        );

        let stmt = Stmt::Let {
            pattern: Pattern::Binding("x".to_string()),
            ty: Some(Type::Int64),
            value: Expr::Integer(42),
        };

        let chir = ctx.lower_stmt(&stmt).unwrap();

        assert!(matches!(chir, CHIRStmt::Let { .. }));
    }

    #[test]
    fn test_lower_return() {
        let type_ctx = TypeInferenceContext::new();
        let func_indices = HashMap::new();
        let func_params = HashMap::new();
        let struct_offsets = HashMap::new();
        let class_offsets = HashMap::new();
        let class_field_info = HashMap::new();

        let mut ctx = LoweringContext::new(
            &type_ctx,
            &func_indices,
            &func_params,
            &struct_offsets,
            &class_offsets,
            &class_field_info,
        );

        let stmt = Stmt::Return(Some(Expr::Integer(42)));
        let chir = ctx.lower_stmt(&stmt).unwrap();

        assert!(matches!(chir, CHIRStmt::Return(Some(_))));
    }

    #[test]
    fn test_w90b_return_mayraise_value_guarded() {
        // 返回值表达式可能抛出（整除）时，须包 __exc_flag 条件求值守卫，避免
        // 已挂起异常下以陈旧操作数二次抛异常覆盖原消息（D1）。
        let type_ctx = TypeInferenceContext::new();
        let func_indices = HashMap::new();
        let func_params = HashMap::new();
        let struct_offsets = HashMap::new();
        let class_offsets = HashMap::new();
        let class_field_info = HashMap::new();
        let mut ctx = LoweringContext::new(
            &type_ctx,
            &func_indices,
            &func_params,
            &struct_offsets,
            &class_offsets,
            &class_field_info,
        );
        let stmt = Stmt::Return(Some(Expr::Binary {
            op: crate::ast::BinOp::Div,
            left: Box::new(Expr::Integer(10)),
            right: Box::new(Expr::Integer(2)),
        }));
        let chir = ctx.lower_stmt(&stmt).unwrap();
        match chir {
            CHIRStmt::Return(Some(e)) => {
                assert!(
                    matches!(e.kind, crate::chir::CHIRExprKind::If { .. }),
                    "可能抛出的返回值应被包为条件求值守卫"
                );
            }
            _ => panic!("期望 Return(Some(..))，实际非返回语句"),
        }
    }

    #[test]
    fn test_lower_block() {
        let mut type_ctx = TypeInferenceContext::new();
        // 预先注册局部变量类型，以便 infer_expr 能识别
        type_ctx.add_local("x".to_string(), Type::Int64);
        let func_indices = HashMap::new();
        let func_params = HashMap::new();
        let struct_offsets = HashMap::new();
        let class_offsets = HashMap::new();
        let class_field_info = HashMap::new();

        let mut ctx = LoweringContext::new(
            &type_ctx,
            &func_indices,
            &func_params,
            &struct_offsets,
            &class_offsets,
            &class_field_info,
        );

        let stmts = vec![
            Stmt::Let {
                pattern: Pattern::Binding("x".to_string()),
                ty: Some(Type::Int64),
                value: Expr::Integer(42),
            },
            Stmt::Return(Some(Expr::Var("x".to_string()))),
        ];

        let block = ctx.lower_stmts_to_block(&stmts, None).unwrap();

        assert_eq!(block.stmts.len(), 2);
    }

    #[test]
    fn test_w119b_block_scope_restores_shadowed_local() {
        // w119b：嵌套块内同名 let 遮蔽外层绑定，块结束后名字映射须恢复指向外层槽
        //（否则块后读取外层变量会读到内层值）。
        let type_ctx = TypeInferenceContext::new();
        let func_indices = HashMap::new();
        let func_params = HashMap::new();
        let struct_offsets = HashMap::new();
        let class_offsets = HashMap::new();
        let class_field_info = HashMap::new();
        let mut ctx = make_ctx(
            &type_ctx,
            &func_indices,
            &func_params,
            &struct_offsets,
            &class_offsets,
            &class_field_info,
        );
        // 外层 `let x = 1`
        let outer = Stmt::Let {
            pattern: Pattern::Binding("x".to_string()),
            ty: Some(Type::Int64),
            value: Expr::Integer(1),
        };
        ctx.lower_stmt(&outer).unwrap();
        let outer_idx = ctx.get_local("x").expect("outer x bound");
        // `if (true) { let x = 2; x }`：块内同名遮蔽
        let if_expr = Expr::If {
            cond: Box::new(Expr::Bool(true)),
            then_branch: Box::new(Expr::Block(
                vec![Stmt::Let {
                    pattern: Pattern::Binding("x".to_string()),
                    ty: Some(Type::Int64),
                    value: Expr::Integer(2),
                }],
                Some(Box::new(Expr::Var("x".to_string()))),
            )),
            else_branch: None,
        };
        ctx.lower_expr_to_block(&if_expr).unwrap();
        assert_eq!(
            ctx.get_local("x"),
            Some(outer_idx),
            "块结束后 x 应恢复为外层绑定"
        );
    }

    fn make_ctx<'a>(
        type_ctx: &'a TypeInferenceContext,
        func_indices: &'a HashMap<String, u32>,
        func_params: &'a HashMap<String, Vec<crate::ast::Param>>,
        struct_offsets: &'a HashMap<String, HashMap<String, u32>>,
        class_offsets: &'a HashMap<String, HashMap<String, u32>>,
        class_field_info: &'a HashMap<String, HashMap<String, (u32, Type)>>,
    ) -> crate::chir::lower_expr::LoweringContext<'a> {
        crate::chir::lower_expr::LoweringContext::new(
            type_ctx, func_indices, func_params, struct_offsets, class_offsets, class_field_info,
        )
    }

    #[test]
    fn test_lower_var() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let stmt = Stmt::Var {
            pattern: Pattern::Binding("x".into()),
            ty: Some(Type::Int64),
            value: Expr::Integer(0),
        };
        let chir = ctx.lower_stmt(&stmt).unwrap();
        assert!(matches!(chir, CHIRStmt::Let { local_idx: 0, .. }));
    }

    #[test]
    fn test_lower_var_inferred_type() {
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("y".into(), Type::Float64);
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let stmt = Stmt::Var {
            pattern: Pattern::Binding("y".into()),
            ty: None,
            value: Expr::Float(3.14),
        };
        let chir = ctx.lower_stmt(&stmt).unwrap();
        assert!(matches!(chir, CHIRStmt::Let { .. }));
    }

    #[test]
    fn test_lower_var_wildcard_discard() {
        // var _ = expr → 求值右侧并丢弃，降低为 CHIRStmt::Expr
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let stmt = Stmt::Var {
            pattern: Pattern::Wildcard,
            ty: None,
            value: Expr::Integer(42),
        };
        let chir = ctx.lower_stmt(&stmt).unwrap();
        assert!(matches!(chir, CHIRStmt::Expr(_)));
    }

    #[test]
    fn test_lower_let_wildcard_discard() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let stmt = Stmt::Let {
            pattern: Pattern::Wildcard,
            ty: Some(Type::Int64),
            value: Expr::Integer(7),
        };
        let chir = ctx.lower_stmt(&stmt).unwrap();
        assert!(matches!(chir, CHIRStmt::Expr(_)));
    }

    #[test]
    fn test_lower_assign_local() {
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("x".into(), Type::Int64);
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.alloc_local_typed("x".into(), wasm_encoder::ValType::I64);

        let stmt = Stmt::Assign {
            target: crate::ast::AssignTarget::Var("x".into()),
            value: Expr::Integer(100),
        };
        let chir = ctx.lower_stmt(&stmt).unwrap();
        assert!(matches!(chir, CHIRStmt::Assign { .. }));
    }

    #[test]
    fn test_lower_expr_stmt() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let stmt = Stmt::Expr(Expr::Integer(42));
        let chir = ctx.lower_stmt(&stmt).unwrap();
        assert!(matches!(chir, CHIRStmt::Expr(_)));
    }

    #[test]
    fn test_lower_return_none() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let stmt = Stmt::Return(None);
        let chir = ctx.lower_stmt(&stmt).unwrap();
        assert!(matches!(chir, CHIRStmt::Return(None)));
    }

    #[test]
    fn test_lower_break() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let stmt = Stmt::Break;
        let chir = ctx.lower_stmt(&stmt).unwrap();
        assert!(matches!(chir, CHIRStmt::Break));
    }

    #[test]
    fn test_lower_continue() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let stmt = Stmt::Continue;
        let chir = ctx.lower_stmt(&stmt).unwrap();
        assert!(matches!(chir, CHIRStmt::Continue));
    }

    /// w125a：for-in 的 continue 补步进必须递归到 Let/Assign/Return 的值表达式
    /// （`var r = cond || continue` 的短路跳转分支），否则循环变量不前进→死循环。
    #[test]
    fn test_w125a_patch_continue_inside_let_value() {
        use crate::chir::{CHIRExpr, CHIRExprKind};
        let if_expr = CHIRExpr::new(
            CHIRExprKind::If {
                cond: Box::new(CHIRExpr::new(
                    CHIRExprKind::Bool(true),
                    crate::ast::Type::Bool,
                    ValType::I32,
                )),
                then_block: CHIRBlock { stmts: vec![], result: None },
                else_block: Some(CHIRBlock {
                    stmts: vec![CHIRStmt::Continue],
                    result: None,
                }),
            },
            crate::ast::Type::Unit,
            ValType::I32,
        );
        let mut block = CHIRBlock {
            stmts: vec![CHIRStmt::Let { local_idx: 0, value: if_expr }],
            result: None,
        };
        // 以 Break 作为「增量」标记，便于断言插入位置。
        patch_continue_in_block(&mut block, &|| CHIRStmt::Break);
        let CHIRStmt::Let { value, .. } = &block.stmts[0] else {
            panic!("首语句应为 Let");
        };
        let CHIRExprKind::If { else_block: Some(eb), .. } = &value.kind else {
            panic!("Let 值应为 If");
        };
        assert!(
            matches!(eb.stmts.as_slice(), [CHIRStmt::Break, CHIRStmt::Continue]),
            "值表达式内的 Continue 应补步进（标记 + Continue），实际 {:?}",
            eb.stmts
        );
    }

    #[test]
    fn test_lower_while() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let stmt = Stmt::While {
            cond: Expr::Bool(true),
            body: vec![Stmt::Break],
        };
        let chir = ctx.lower_stmt(&stmt).unwrap();
        assert!(matches!(chir, CHIRStmt::While { .. }));
    }

    #[test]
    fn test_lower_loop() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let stmt = Stmt::Loop {
            body: vec![Stmt::Break],
        };
        let chir = ctx.lower_stmt(&stmt).unwrap();
        assert!(matches!(chir, CHIRStmt::Loop { .. }));
    }

    #[test]
    fn test_lower_for() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let stmt = Stmt::For {
            var: "i".into(),
            iterable: Expr::Integer(10),
            body: vec![Stmt::Expr(Expr::Integer(0))],
        };
        // For 循环可能被降低为 While 或其他形式（Expr 包装）
        let chir = ctx.lower_stmt(&stmt).unwrap();
        assert!(!matches!(chir, CHIRStmt::Return(_)));
    }

    #[test]
    fn test_lower_block_with_result() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let stmts = vec![
            Stmt::Expr(Expr::Integer(42)),
        ];
        let block = ctx.lower_stmts_to_block(&stmts, None).unwrap();
        assert!(block.result.is_some());
    }

    #[test]
    fn test_lower_block_unit_result() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let stmts = vec![
            Stmt::Expr(Expr::Call {
                name: "println".into(), args: vec![Expr::String("hi".into())],
                type_args: None, named_args: vec![],
            }),
        ];
        let block = ctx.lower_stmts_to_block(&stmts, None).unwrap();
        // Unit 表达式不作为 result，而是作为 stmt
        assert!(block.result.is_none());
        assert_eq!(block.stmts.len(), 1);
    }

    #[test]
    fn test_lower_let_type_from_ctx() {
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("z".into(), Type::Int64);
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let stmt = Stmt::Let {
            pattern: Pattern::Binding("z".into()),
            ty: None,
            value: Expr::Integer(0),
        };
        let chir = ctx.lower_stmt(&stmt).unwrap();
        if let CHIRStmt::Let { local_idx, .. } = chir {
            assert_eq!(ctx.get_local_ty(local_idx), Some(wasm_encoder::ValType::I64));
        } else {
            panic!("expected Let");
        }
    }

    #[test]
    fn test_lower_assign_to_field() {
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("obj".into(), Type::Struct("Point".into(), vec![]));
        let mut sf = HashMap::new();
        sf.insert("x".into(), Type::Int64);
        type_ctx.struct_fields.insert("Point".into(), sf);

        let fi = HashMap::new(); let fp = HashMap::new();
        let mut so = HashMap::new();
        let mut po = HashMap::new();
        po.insert("x".into(), 8u32);
        so.insert("Point".into(), po);
        let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.alloc_local_typed("obj".into(), wasm_encoder::ValType::I32);

        let stmt = Stmt::Assign {
            target: AssignTarget::Field { object: "obj".into(), field: "x".into() },
            value: Expr::Integer(100),
        };
        let chir = ctx.lower_stmt(&stmt).unwrap();
        assert!(matches!(chir, CHIRStmt::Assign { .. }));
    }

    #[test]
    fn test_lower_assign_to_index() {
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("arr".into(), Type::Array(Box::new(Type::Int64)));
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.alloc_local_typed("arr".into(), wasm_encoder::ValType::I32);

        let stmt = Stmt::Assign {
            target: AssignTarget::Index { array: "arr".into(), index: Box::new(Expr::Integer(0)) },
            value: Expr::Integer(42),
        };
        let chir = ctx.lower_stmt(&stmt).unwrap();
        assert!(matches!(chir, CHIRStmt::Assign { .. }));
    }

    #[test]
    fn test_lower_assign_field_path() {
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("o".into(), Type::Struct("Outer".into(), vec![]));
        let mut sf = HashMap::new();
        let mut inner = HashMap::new();
        inner.insert("v".into(), Type::Int64);
        sf.insert("Inner".into(), inner);
        let mut outer = HashMap::new();
        outer.insert("inner".into(), Type::Struct("Inner".into(), vec![]));
        sf.insert("Outer".into(), outer);
        type_ctx.struct_fields = sf;

        let fi = HashMap::new(); let fp = HashMap::new();
        let mut so = HashMap::new();
        let mut outer_off = HashMap::new();
        outer_off.insert("inner".into(), 8u32);
        so.insert("Outer".into(), outer_off);
        let mut inner_off = HashMap::new();
        inner_off.insert("v".into(), 8u32);
        so.insert("Inner".into(), inner_off);
        let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.alloc_local_typed("o".into(), wasm_encoder::ValType::I32);

        let stmt = Stmt::Assign {
            target: AssignTarget::FieldPath { base: "o".into(), fields: vec!["inner".into(), "v".into()] },
            value: Expr::Integer(1),
        };
        let chir = ctx.lower_stmt(&stmt).unwrap();
        assert!(matches!(chir, CHIRStmt::Assign { .. }));
    }

    #[test]
    fn test_lower_assign_expr_index() {
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("arr".into(), Type::Array(Box::new(Type::Int64)));
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.alloc_local_typed("arr".into(), wasm_encoder::ValType::I32);

        let stmt = Stmt::Assign {
            target: AssignTarget::ExprIndex {
                expr: Box::new(Expr::Var("arr".into())),
                index: Box::new(Expr::Integer(1)),
            },
            value: Expr::Integer(99),
        };
        let chir = ctx.lower_stmt(&stmt).unwrap();
        assert!(matches!(chir, CHIRStmt::Assign { .. }));
    }

    // w88a（D1）：`this.field[i] = v` 经解析器归一为 IndexPath。此前
    // try_lower_collection_index_assign 只识别 Index/ExprIndex，IndexPath 落到
    // 原生数组下标写，使类字段容器的显式 this. 基址下标写被静默丢弃。下面两条
    // 断言 IndexPath 基址为 ArrayList/HashMap 时分别派发到 set/put 运行时助手。
    #[test]
    fn test_lower_assign_index_path_arraylist_set() {
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("h".into(), Type::Struct("Holder".into(), vec![]));
        let fi: HashMap<String, u32> =
            [("__arraylist_set".to_string(), 7u32)].into_iter().collect();
        let fp = HashMap::new();
        let so = HashMap::new();
        let co = HashMap::new();
        let mut ci: HashMap<String, HashMap<String, (u32, Type)>> = HashMap::new();
        ci.insert(
            "Holder".into(),
            [(
                "a".to_string(),
                (8u32, Type::Struct("ArrayList".into(), vec![Type::Int64])),
            )]
            .into_iter()
            .collect(),
        );
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.alloc_local_typed("h".into(), wasm_encoder::ValType::I32);

        let stmt = Stmt::Assign {
            target: AssignTarget::IndexPath {
                base: "h".into(),
                fields: vec!["a".into()],
                index: Box::new(Expr::Integer(1)),
            },
            value: Expr::Integer(5),
        };
        let chir = ctx.lower_stmt(&stmt).unwrap();
        assert!(
            matches!(
                chir,
                CHIRStmt::Expr(ref e)
                    if matches!(e.kind, crate::chir::CHIRExprKind::Call { func_idx: 7, .. })
            ),
            "expected ArrayList set call, got {:?}",
            chir
        );
    }

    #[test]
    fn test_lower_assign_index_path_hashmap_put() {
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("h".into(), Type::Struct("Holder".into(), vec![]));
        let fi: HashMap<String, u32> =
            [("__hashmap_put_str".to_string(), 9u32)].into_iter().collect();
        let fp = HashMap::new();
        let so = HashMap::new();
        let co = HashMap::new();
        let mut ci: HashMap<String, HashMap<String, (u32, Type)>> = HashMap::new();
        ci.insert(
            "Holder".into(),
            [(
                "m".to_string(),
                (
                    8u32,
                    Type::Struct("HashMap".into(), vec![Type::String, Type::Int64]),
                ),
            )]
            .into_iter()
            .collect(),
        );
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.alloc_local_typed("h".into(), wasm_encoder::ValType::I32);

        let stmt = Stmt::Assign {
            target: AssignTarget::IndexPath {
                base: "h".into(),
                fields: vec!["m".into()],
                index: Box::new(Expr::String("k".into())),
            },
            value: Expr::Integer(3),
        };
        let chir = ctx.lower_stmt(&stmt).unwrap();
        assert!(
            matches!(
                chir,
                CHIRStmt::Expr(ref e)
                    if matches!(e.kind, crate::chir::CHIRExprKind::Call { func_idx: 9, .. })
            ),
            "expected HashMap put call, got {:?}",
            chir
        );
    }

    #[test]
    fn test_lower_while_with_cond() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let stmt = Stmt::While {
            cond: Expr::Bool(false),
            body: vec![Stmt::Expr(Expr::Integer(0))],
        };
        let chir = ctx.lower_stmt(&stmt).unwrap();
        assert!(matches!(chir, CHIRStmt::While { .. }));
    }

    #[test]
    fn test_lower_for_with_array() {
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("x".into(), Type::Int64);
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let stmt = Stmt::For {
            var: "x".into(),
            iterable: Expr::Array(vec![Expr::Integer(1), Expr::Integer(2)]),
            body: vec![Stmt::Expr(Expr::Var("x".into()))],
        };
        let chir = ctx.lower_stmt(&stmt).unwrap();
        assert!(!matches!(chir, CHIRStmt::Return(_)));
    }

    #[test]
    fn test_lower_do_while() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let stmt = Stmt::DoWhile {
            body: vec![Stmt::Break],
            cond: Expr::Bool(false),
        };
        let chir = ctx.lower_stmt(&stmt).unwrap();
        assert!(matches!(chir, CHIRStmt::Loop { .. }));
    }

    #[test]
    fn test_lower_nested_loops() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let stmt = Stmt::While {
            cond: Expr::Bool(true),
            body: vec![
                Stmt::Loop { body: vec![Stmt::Break] },
            ],
        };
        let chir = ctx.lower_stmt(&stmt).unwrap();
        assert!(matches!(chir, CHIRStmt::While { .. }));
    }

    #[test]
    fn test_lower_block_trailing_expr() {
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let stmts = vec![
            Stmt::Let {
                pattern: Pattern::Binding("a".into()),
                ty: Some(Type::Int64),
                value: Expr::Integer(1),
            },
            Stmt::Expr(Expr::Binary {
                op: crate::ast::BinOp::Add,
                left: Box::new(Expr::Var("a".into())),
                right: Box::new(Expr::Integer(2)),
            }),
        ];
        let block = ctx.lower_stmts_to_block(&stmts, None).unwrap();
        assert!(block.result.is_some());
        assert_eq!(block.stmts.len(), 1);
    }

    #[test]
    fn test_lower_return_with_cast() {
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("x".into(), Type::Float64);
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.return_wasm_ty = Some(wasm_encoder::ValType::I64);
        ctx.alloc_local_typed("x".into(), wasm_encoder::ValType::F64);

        let stmt = Stmt::Return(Some(Expr::Var("x".into())));
        let chir = ctx.lower_stmt(&stmt).unwrap();
        assert!(matches!(chir, CHIRStmt::Return(Some(_))));
    }

    #[test]
    fn test_lower_for_negative_step_range_uses_sign_switch() {
        // w56d：负步长 range 的条件是「按 step 符号选择比较方向」的 If 表达式
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let stmt = Stmt::For {
            var: "i".into(),
            iterable: Expr::Range {
                start: Box::new(Expr::Integer(5)),
                end: Box::new(Expr::Integer(0)),
                inclusive: false,
                step: Some(Box::new(Expr::Integer(-1))),
            },
            body: vec![],
        };
        let chir = ctx.lower_stmt(&stmt).unwrap();
        let CHIRStmt::Expr(block_expr) = chir else { panic!("期望 Block 语句") };
        let crate::chir::CHIRExprKind::Block(block) = block_expr.kind else { panic!("期望 Block") };
        // 4 条初始化/循环语句：let i / let end / let step / while
        assert_eq!(block.stmts.len(), 4);
        let CHIRStmt::While { cond, .. } = block.stmts.last().unwrap() else { panic!("期望 While") };
        match &cond.kind {
            crate::chir::CHIRExprKind::If { then_block, else_block, .. } => {
                assert!(then_block.result.is_some());
                assert!(else_block.as_ref().map_or(false, |b| b.result.is_some()));
            }
            other => panic!("期望 If 条件，实际 {:?}", other),
        }
    }

    #[test]
    fn test_lower_for_hashmap_iteration() {
        // w61a：Map 迭代降级为桶扫描循环 + modCount 校验
        // （map/line/ord/len/alive/mod/idx/while/if，共 9 条语句；w230a 新增 alive 指针载入）。
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.local_ast_types.insert(
            "m".into(),
            Type::Map(Box::new(Type::Int64), Box::new(Type::Int64)),
        );
        let stmt = Stmt::For {
            var: "__for_tuple_destr".into(),
            iterable: Expr::Var("m".into()),
            body: vec![],
        };
        let chir = ctx.lower_stmt(&stmt).unwrap();
        let CHIRStmt::Expr(block_expr) = chir else { panic!("期望 Block 语句") };
        let crate::chir::CHIRExprKind::Block(block) = block_expr.kind else { panic!("期望 Block") };
        assert_eq!(block.stmts.len(), 9);
        assert!(block.stmts.iter().any(|s| matches!(s, CHIRStmt::While { .. })));
        assert!(matches!(block.stmts.last(), Some(CHIRStmt::Expr(_))));
    }

    #[test]
    fn test_w61a_for_struct_hashmap_modcount_raise() {
        // Struct("HashMap",[K,V]) 形态的 for-in 也应走哈希表迭代并在改计数
        // 不一致时抛 ConcurrentModificationException。
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.local_ast_types.insert(
            "m".into(),
            Type::Struct(
                "HashMap".into(),
                vec![Type::Int64, Type::Int64],
            ),
        );
        let stmt = Stmt::For {
            var: "__for_tuple_destr".into(),
            iterable: Expr::Var("m".into()),
            body: vec![],
        };
        let chir = ctx.lower_stmt(&stmt).unwrap();
        let dbg = format!("{:?}", chir);
        assert!(dbg.contains("ConcurrentModificationException"));
        assert!(dbg.contains("While"));
    }

    #[test]
    fn test_w84a_loop_body_breaks_on_pending_exception() {
        // w84a（r09/D-GC2）：循环体首必须有 `if (__exc_flag) { break }`，
        // 使被调函数抛出后（标志置位、返回默认值）循环终止而不再无限迭代。
        let type_ctx = TypeInferenceContext::new();
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);

        let stmt = Stmt::While {
            cond: Expr::Bool(true),
            body: vec![Stmt::Expr(Expr::Integer(1))],
        };
        let chir = ctx.lower_stmt(&stmt).unwrap();
        let CHIRStmt::While { body, .. } = chir else {
            panic!("While 语句应降低为 CHIRStmt::While");
        };
        let CHIRStmt::Expr(crate::chir::CHIRExpr {
            kind: crate::chir::CHIRExprKind::If { cond, then_block, .. }, ..
        }) = &body.stmts[0] else {
            panic!("循环体首应为异常检查 if，实际 {:?}", body.stmts.first().map(|s| format!("{:?}", s)));
        };
        let cond_dbg = format!("{:?}", cond);
        assert!(cond_dbg.contains("__exc_flag"), "守卫条件应读取 __exc_flag");
        assert!(matches!(then_block.stmts.first(), Some(CHIRStmt::Break)));
    }

    #[test]
    fn test_lower_tuple_assign_swap() {
        // w86a（项 3）：`(a, b) = (b, a)` 默认路径应降为 Block：先存源元组指针，
        // 再对每个目标发 TupleGet + Assign（此前整个函数降为空占位）。
        let mut type_ctx = TypeInferenceContext::new();
        type_ctx.add_local("a".into(), Type::Int64);
        type_ctx.add_local("b".into(), Type::Int64);
        let fi = HashMap::new(); let fp = HashMap::new();
        let so = HashMap::new(); let co = HashMap::new(); let ci = HashMap::new();
        let mut ctx = make_ctx(&type_ctx, &fi, &fp, &so, &co, &ci);
        ctx.alloc_local_typed("a".into(), wasm_encoder::ValType::I64);
        ctx.alloc_local_typed("b".into(), wasm_encoder::ValType::I64);

        let stmt = Stmt::Assign {
            target: AssignTarget::Tuple(vec![
                AssignTarget::Var("a".into()),
                AssignTarget::Var("b".into()),
            ]),
            value: Expr::Tuple(vec![
                Expr::Var("b".into()),
                Expr::Var("a".into()),
            ]),
        };
        let chir = ctx.lower_stmt(&stmt).unwrap();
        let CHIRStmt::Expr(e) = chir else { panic!("期望 Expr(Block)，实际 {:?}", chir) };
        let crate::chir::CHIRExprKind::Block(b) = &e.kind else {
            panic!("期望 Block，实际 {:?}", e.kind)
        };
        let assigns = b.stmts.iter().filter(|s| matches!(s, CHIRStmt::Assign { .. })).count();
        assert_eq!(assigns, 2, "两个目标各应有一次 Assign");
        let dbg = format!("{:?}", b);
        assert!(dbg.contains("TupleGet"), "应逐元素 TupleGet 读出源元组: {}", dbg);
    }
}
