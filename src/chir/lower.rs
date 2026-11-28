//! AST → CHIR 完整降低（Lowering）

use crate::ast::{Function, Param, Program, Type};
use crate::chir::{CHIRFunction, CHIRProgram, CHIRParam};
use crate::chir::type_inference::TypeInferenceContext;
use crate::chir::lower_expr::LoweringContext;
use crate::chir::gc::GcTypeMap;
use std::collections::HashMap;

/// 降低函数
pub fn lower_function(
    func: &Function,
    base_type_ctx: &TypeInferenceContext,
    gc_types: &GcTypeMap,
    func_indices: &HashMap<String, u32>,
    func_params: &HashMap<String, Vec<Param>>,
    struct_field_offsets: &HashMap<String, HashMap<String, u32>>,
    class_field_offsets: &HashMap<String, HashMap<String, u32>>,
    class_field_info: &HashMap<String, HashMap<String, (u32, Type)>>,
    class_extends: &HashMap<String, String>,
    func_return_types: &HashMap<String, Type>,
    enum_defs: &[crate::ast::EnumDef],
    current_class_name: Option<&str>,
    lambda_base: u32,
) -> Result<CHIRFunction, String> {
    // 为每个函数创建局部类型推断上下文（包含参数和局部变量）
    let mut type_ctx = base_type_ctx.clone();
    for param in &func.params {
        type_ctx.add_local(param.name.clone(), param.ty.clone());
    }
    // 类方法：将类字段作为局部变量注册到类型推断上下文
    // 使 infer_expr(Expr::Var("fieldName")) 能正确推断字段类型
    if let Some(class_name) = current_class_name {
        // 注册 this/self 的类型，使 this.field 能正确推断
        let class_ty = Type::Struct(class_name.to_string(), vec![]);
        if !type_ctx.locals.contains_key("this") {
            type_ctx.add_local("this".to_string(), class_ty.clone());
        }
        if !type_ctx.locals.contains_key("self") {
            type_ctx.add_local("self".to_string(), class_ty);
        }
        if let Some(fields) = class_field_info.get(class_name) {
            for (field_name, (_, field_ty)) in fields {
                if !type_ctx.locals.contains_key(field_name) {
                    type_ctx.add_local(field_name.clone(), field_ty.clone());
                }
            }
        }
    }
    // 预扫描函数体中的 let/var 声明类型
    type_ctx.collect_locals_from_function(func);

    let return_ty = func.return_type.clone().unwrap_or(crate::ast::Type::Unit);
    let return_wasm = match &return_ty {
        crate::ast::Type::Unit | crate::ast::Type::Nothing => None,
        t => Some(gc_types.gc_wasm_ty(t)),
    };

    let mut ctx = LoweringContext::new(
        &type_ctx,
        func_indices,
        func_params,
        struct_field_offsets,
        class_field_offsets,
        class_field_info,
    );
    ctx.return_wasm_ty = return_wasm;
    ctx.return_ast_ty = Some(return_ty.clone());
    ctx.class_extends = class_extends.clone();
    ctx.func_return_types = func_return_types.clone();
    ctx.enum_defs = enum_defs.to_vec();
    ctx.lambda_counter = lambda_base;
    ctx.gc_types = gc_types.clone();

    // 处理参数（分配局部变量索引，同时记录类型供赋值时强制类型转换）
    let mut params = Vec::new();
    for param in &func.params {
        let wasm_ty = gc_types.gc_wasm_ty(&param.ty);
        // 使用 alloc_local_typed 记录参数 WASM 类型，
        // 使 Stmt::Assign 对参数赋值时能正确插入类型强制转换（如 TCO 生成的 param = tmp）
        let local_idx = ctx.alloc_local_typed(param.name.clone(), wasm_ty);
        ctx.local_ast_types.insert(param.name.clone(), param.ty.clone());
        params.push(CHIRParam {
            name: param.name.clone(),
            ty: param.ty.clone(),
            wasm_ty,
            local_idx,
        });
    }

    // 如果是类实例方法，设置隐式 this 字段访问上下文
    // 实例方法 params[0] 名为 "this"，且调用者提供了类名
    if let Some(class_name) = current_class_name {
        let is_init = func.name.starts_with("__") && func.name.ends_with("_init");
        if is_init {
            // init 函数：allocate this local after params（由 chir_codegen prologue 赋值）
            let this_wasm = gc_types.gc_wasm_ty(&crate::ast::Type::Struct(class_name.to_string(), vec![]));
            let this_idx = ctx.alloc_local_typed("this".to_string(), this_wasm);
            ctx.current_class = Some((class_name.to_string(), this_idx));
        } else if let Some(this_param) = params.first() {
            if this_param.name == "this" {
                ctx.current_class = Some((class_name.to_string(), this_param.local_idx));
            }
        }
    }

    // 转换函数体
    let body = ctx.lower_stmts_to_block(&func.body)?;

    // 返回类型
    let return_ty = func.return_type.clone().unwrap_or(Type::Unit);
    let return_wasm_ty = match &return_ty {
        Type::Unit | Type::Nothing => wasm_encoder::ValType::I32, // 占位，Unit 函数无返回值
        t => gc_types.gc_wasm_ty(t),
    };

    Ok(CHIRFunction {
        name: func.name.clone(),
        params,
        return_ty,
        return_wasm_ty,
        locals: Vec::new(),
        body,
        local_wasm_types: ctx.local_wasm_tys.clone(),
    })
}

/// 降低程序
pub fn lower_program(program: &Program) -> Result<CHIRProgram, String> {
    // 构建类型推断上下文
    let type_ctx = TypeInferenceContext::from_program(program);
    // G1：WasmGC 类型映射（仅 --gc 下登记叶子类；否则为空表，行为不变）
    let mut gc_types = GcTypeMap::build(program);

    // G1 安全网：线性侧容器（Array/Option/...）仍存 i32 指针，不得承载 ref。
    // 降落后扫描 CHIR，若某已登记类出现在容器类型中（包括推断出的
    // `[C(...)]` / `Array<C>(...)`，无显式注解的场合），将其移出映射并重降。
    for _ in 0..8 {
        let chir = lower_program_with(program, &type_ctx, &gc_types)?;
        if gc_types.structs.is_empty() {
            return Ok(chir);
        }
        let mut bad: std::collections::HashSet<String> = std::collections::HashSet::new();
        for f in &chir.functions {
            collect_chir_unsafe(&f.body, &gc_types, &mut bad);
        }
        if std::env::var("CJWASM_GC_DEBUG").is_ok() {
            eprintln!("[gc] safety scan bad={:?}", bad);
        }
        if bad.is_empty() {
            if std::env::var("CJWASM_DUMP_CHIR").is_ok() {
                eprintln!("{:#?}", chir);
            }
            return Ok(chir);
        }
        for n in bad {
            gc_types.structs.remove(&n);
        }
    }
    lower_program_with(program, &type_ctx, &gc_types)
}

/// 收集 CHIR 中「出现在线性容器类型里的已登记类」。
fn collect_chir_unsafe(
    block: &crate::chir::CHIRBlock,
    map: &GcTypeMap,
    out: &mut std::collections::HashSet<String>,
) {
    let mut scan_expr = |e: &crate::chir::CHIRExpr,
                         out: &mut std::collections::HashSet<String>| {
        fn inner_ty(ty: &Type, map: &GcTypeMap, out: &mut std::collections::HashSet<String>) {
            match ty {
                Type::Array(t) | Type::VArray(t, _) => {
                    // G3：Array 仍是线性容器 → 其中类必须回退；G4 起 Array<类> 迁移。
                    if !crate::chir::gc::GC4_ARRAYS {
                        mark_inner(t, map, out)
                    }
                }
                Type::Slice(t) => mark_inner(t, map, out),
                Type::Option(t) => {
                    // G3：Option<类> 是可空 ref；但 Option<线性容器> 仍要检查其内部。
                    if !matches!(t.as_ref(), Type::Struct(_, _)) {
                        inner_ty(t, map, out)
                    }
                }
                Type::Result(a, b) | Type::Map(a, b) => {
                    mark_inner(a, map, out);
                    mark_inner(b, map, out);
                }
                Type::Tuple(ts) => {
                    for t in ts {
                        mark_inner(t, map, out);
                    }
                }
                Type::Function { params, ret } => {
                    for p in params {
                        mark_inner(p, map, out);
                    }
                    if let Some(r) = ret.as_ref() {
                        mark_inner(r, map, out);
                    }
                }
                _ => {}
            }
        }
        fn mark_inner(ty: &Type, map: &GcTypeMap, out: &mut std::collections::HashSet<String>) {
            match ty {
                Type::Struct(name, _) => {
                    if map.structs.contains_key(name) {
                        out.insert(name.clone());
                    }
                }
                _ => inner_ty(ty, map, out),
            }
        }
        inner_ty(&e.ty, map, out);
        collect_chir_expr(e, map, out);
    };
    for st in &block.stmts {
        match st {
            crate::chir::CHIRStmt::Let { value, .. } => scan_expr(value, out),
            crate::chir::CHIRStmt::Assign { target, value } => {
                scan_expr(value, out);
                if let crate::chir::CHIRLValue::Field { object, .. } = target {
                    scan_expr(object, out);
                }
            }
            crate::chir::CHIRStmt::Expr(e) => scan_expr(e, out),
            crate::chir::CHIRStmt::Return(Some(e)) => scan_expr(e, out),
            crate::chir::CHIRStmt::While { cond, body } => {
                scan_expr(cond, out);
                collect_chir_unsafe(body, map, out);
            }
            crate::chir::CHIRStmt::Loop { body } => collect_chir_unsafe(body, map, out),
            _ => {}
        }
    }
    if let Some(r) = &block.result {
        scan_expr(r, out);
    }
}

fn collect_chir_expr(
    e: &crate::chir::CHIRExpr,
    map: &GcTypeMap,
    out: &mut std::collections::HashSet<String>,
) {
    use crate::chir::CHIRExprKind as K;
    let scan = |x: &crate::chir::CHIRExpr, out: &mut std::collections::HashSet<String>| {
        if let Type::Struct(name, _) = &x.ty {
            // 直接裸露的类值不构成问题（GC 路径）；仅容器型有问题
        }
        let mut tmp: std::collections::HashSet<String> = std::collections::HashSet::new();
        collect_chir_expr(x, map, &mut tmp);
        out.extend(tmp);
        // 容器类型检查
        fn check(
            ty: &Type,
            map: &GcTypeMap,
            out: &mut std::collections::HashSet<String>,
        ) {
            fn walk(
                ty: &Type,
                map: &GcTypeMap,
                out: &mut std::collections::HashSet<String>,
            ) {
                match ty {
                    Type::Struct(name, _) => {
                        if map.structs.contains_key(name) {
                            out.insert(name.clone());
                        }
                    }
                    Type::Array(t) | Type::VArray(t, _) => {
                        if !crate::chir::gc::GC4_ARRAYS {
                            walk(t, map, out)
                        }
                    }
                    Type::Slice(t) => walk(t, map, out),
                    Type::Option(t) => {
                        if !matches!(t.as_ref(), Type::Struct(_, _)) {
                            walk(t, map, out)
                        }
                    }
                    Type::Result(a, b) | Type::Map(a, b) => {
                        walk(a, map, out);
                        walk(b, map, out);
                    }
                    Type::Tuple(ts) => {
                        for t in ts {
                            walk(t, map, out);
                        }
                    }
                    Type::Function { params, ret } => {
                        for p in params {
                            walk(p, map, out);
                        }
                        if let Some(r) = ret.as_ref() {
                            walk(r, map, out);
                        }
                    }
                    _ => {}
                }
            }
            match ty {
                Type::Array(_) | Type::VArray(_, _) | Type::Option(_) | Type::Slice(_)
                | Type::Result(_, _) | Type::Map(_, _) | Type::Tuple(_)
                | Type::Function { .. } => walk(ty, map, out),
                _ => {}
            }
        }
        check(&x.ty, map, out);
    };
    match &e.kind {
        K::Binary { left, right, .. } => { scan(left, out); scan(right, out); }
        K::Unary { expr, .. } => scan(expr, out),
        K::Call { args, .. } => { for a in args { scan(a, out); } }
        K::MethodCall { receiver, args, .. } => { scan(receiver, out); for a in args { scan(a, out); } }
        K::Load { ptr, .. } => scan(ptr, out),
        K::Store { ptr, value, .. } => { scan(ptr, out); scan(value, out); }
        K::If { cond, then_block, else_block } => {
            scan(cond, out);
            collect_chir_unsafe(then_block, map, out);
            if let Some(b) = else_block { collect_chir_unsafe(b, map, out); }
        }
        K::Match { subject, arms } => {
            scan(subject, out);
            for arm in arms { collect_chir_unsafe(&arm.body, map, out); }
        }
        K::Block(b) => collect_chir_unsafe(b, map, out),
        K::Cast { expr, .. } => scan(expr, out),
        K::ArrayNew { len, init } => { scan(len, out); scan(init, out); }
        K::ArrayLiteral { elements } => { for el in elements { scan(el, out); } }
        K::ArrayGet { array, index } => { scan(array, out); scan(index, out); }
        K::ArraySet { array, index, value } => { scan(array, out); scan(index, out); scan(value, out); }
        K::TupleNew { elements } => { for el in elements { scan(el, out); } }
        K::TupleGet { tuple, .. } => scan(tuple, out),
        K::StructNew { fields, .. } => { for (_, f) in fields { scan(f, out); } }
        K::FieldGet { object, .. } => scan(object, out),
        K::FieldSet { object, value, .. } => { scan(object, out); scan(value, out); }
        K::Print { arg, .. } => { if let Some(a) = arg { scan(a, out); } }
        K::MathUnary { arg, .. } => scan(arg, out),
        K::MathBinary { left, right, .. } => { scan(left, out); scan(right, out); }
        K::BuiltinAbs { val, .. } => scan(val, out),
        K::BuiltinCompareTo { left, right } => { scan(left, out); scan(right, out); }
        K::BuiltinStringIsEmpty { val } => scan(val, out),
        K::CallIndirect { args, callee, .. } => { for a in args { scan(a, out); } scan(callee, out); }
        _ => {}
    }
}

fn lower_program_with(
    program: &Program,
    type_ctx: &TypeInferenceContext,
    gc_types: &GcTypeMap,
) -> Result<CHIRProgram, String> {

    // 构建函数索引表（偏移 4 跳过 WASI 导入：fd_write=0, proc_exit=1, clock_time_get=2, random_get=3）
    // 同名不同参数的函数（重载）使用 "name$arity" 修饰名，优先精确匹配
    let import_offset: u32 = 4;
    let mut func_indices = HashMap::new();
    let mut all_funcs: Vec<&Function> = program.functions.iter().collect();

    // 将类方法提取为顶级函数
    let class_methods_owned: Vec<Function> = program.classes.iter()
        .flat_map(|c| c.methods.iter().map(|m| m.func.clone()))
        .collect();
    all_funcs.extend(class_methods_owned.iter());

    // 为有 init 的类生成 __ClassName_init 函数
    let init_funcs_owned: Vec<Function> = program.classes.iter()
        .filter(|c| c.type_params.is_empty())
        .filter_map(|c| {
            c.init.as_ref().map(|init_def| {
                Function {
                    is_unsafe: false,
                    is_mut: false,
                    is_c_func: false,
                    is_const: false,
                    visibility: crate::ast::Visibility::Public,
                    name: format!("__{}_init", c.name),
                    type_params: vec![],
                    constraints: vec![],
                    params: init_def.params.clone(),
                    return_type: Some(Type::Struct(c.name.clone(), vec![])),
                    throws: None,
                    body: init_def.body.clone(),
                    extern_import: None,
                }
            })
        })
        .collect();
    all_funcs.extend(init_funcs_owned.iter());

    // extend 方法提取为顶级函数（parser 已完成 TypeName.method 命名 + this 首参插入）
    let extend_methods_owned: Vec<Function> = program.extends.iter()
        .flat_map(|ext| ext.methods.iter().cloned())
        .collect();
    all_funcs.extend(extend_methods_owned.iter());

    // w31a：局部函数（Stmt::LocalFunc）提升为顶级函数，使名字可解析
    // （原 CHIR 路径完全忽略局部函数，`func foo()` + `foo()` 调用会退化为零值）。
    let mut local_funcs_owned: Vec<Function> = Vec::new();
    {
        let funcs_snapshot: Vec<&Function> = all_funcs.clone();
        for func in &funcs_snapshot {
            collect_local_funcs_from_stmts(&func.body, &mut local_funcs_owned);
        }
    }
    all_funcs.extend(local_funcs_owned.iter());

    // Lambda 预扫描：收集所有 Lambda 表达式并生成 __lambda_N 函数
    let mut lambda_counter = 0u32;
    let mut lambda_funcs: Vec<Function> = Vec::new();
    {
        let funcs_snapshot: Vec<&Function> = all_funcs.clone();
        for func in &funcs_snapshot {
            for stmt in &func.body {
                collect_lambdas_from_stmt(stmt, &mut lambda_counter, &mut lambda_funcs);
            }
        }
    }
    let lambda_funcs_owned = lambda_funcs;
    all_funcs.extend(lambda_funcs_owned.iter());

    for (i, func) in all_funcs.iter().enumerate() {
        let idx = import_offset + i as u32;
        // 修饰名（按参数数量）：精确匹配重载版本
        let mangled = format!("{}${}", func.name, func.params.len());
        func_indices.insert(mangled, idx);
        // 原名：仅当尚未注册时插入（保留首个定义的覆盖规则；重载场景应走修饰名路径）
        func_indices.entry(func.name.clone()).or_insert(idx);
    }

    // 注册运行时助手函数索引（与 CHIRCodeGen 中的 RT_NAMES 顺序一致）
    let rt_base = import_offset + all_funcs.len() as u32;
    let rt_names = [
        "__rt_println_i64", "__rt_print_i64",
        "__rt_println_str", "__rt_print_str",
        "__rt_println_bool", "__rt_print_bool",
        "__rt_println_empty",
        "__alloc",
        "sin", "cos", "tan", "exp", "log", "pow",
        "__i64_to_str", "__bool_to_str", "__str_to_i64",
        "__str_concat", "__f64_to_str",
        "now", "randomInt64", "randomFloat64",
        "__str_contains", "__str_starts_with", "__str_ends_with", "__str_trim",
        "__str_to_array", "__str_index_of", "__str_replace",
        // Collections (must match RT_NAMES in chir_codegen.rs)
        "__arraylist_new", "__arraylist_append", "__arraylist_get", "__arraylist_set", "__arraylist_remove", "__arraylist_size",
        "__hashmap_new", "__hashmap_put", "__hashmap_get", "__hashmap_contains", "__hashmap_remove", "__hashmap_size",
        "__hashset_new", "__hashset_add", "__hashset_contains", "__hashset_size",
        "__pow_i64", "__pow_f64",
        "__str_repeat",
        // w31a: checked 模式助手（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__checked_add_i32", "__checked_sub_i32", "__checked_mul_i32",
        "__checked_add_i64", "__checked_sub_i64", "__checked_mul_i64",
        "__checked_addu_i32", "__checked_subu_i32", "__checked_mulu_i32",
        "__checked_addu_i64", "__checked_subu_i64", "__checked_mulu_i64",
        "__checked_str_eq",
        "__arr_get_i32", "__arr_get_i64", "__arr_get_f64",
        "__arr_set_i32", "__arr_set_i64", "__arr_set_f64",
        // w52b: String API 余项（必须与 chir_codegen.rs 的 RT_NAMES 尾部一致）
        "__str_index_of_byte", "__str_last_index_of", "__str_last_index_of_byte",
    ];
    for (i, name) in rt_names.iter().enumerate() {
        func_indices.insert(name.to_string(), rt_base + i as u32);
    }

    // 构建结构体字段偏移表
    let mut struct_field_offsets = HashMap::new();
    for struct_def in &program.structs {
        let mut offsets = HashMap::new();
        let mut offset = 0u32;
        for field in &struct_def.fields {
            offsets.insert(field.name.clone(), offset);
            offset += field.ty.size() as u32;
        }
        struct_field_offsets.insert(struct_def.name.clone(), offsets);
    }
    // Range 虚拟结构体：[start:i64(8 bytes), end:i64(8 bytes)]
    {
        let mut range_offsets = HashMap::new();
        range_offsets.insert("start".to_string(), 0u32);
        range_offsets.insert("end".to_string(), 8u32);
        struct_field_offsets.insert("Range".to_string(), range_offsets);
    }

    // 构建类字段偏移表 + 完整字段信息（含类型）
    let mut class_field_offsets = HashMap::new();
    let mut class_field_info: HashMap<String, HashMap<String, (u32, Type)>> = HashMap::new();
    // struct 字段也加入 class_field_info，供 struct 方法中 this.field 访问
    for struct_def in &program.structs {
        let mut offsets = HashMap::new();
        let mut info = HashMap::new();
        let mut offset = 0u32;
        for field in &struct_def.fields {
            offsets.insert(field.name.clone(), offset);
            info.insert(field.name.clone(), (offset, field.ty.clone()));
            offset += field.ty.size() as u32;
        }
        class_field_offsets.insert(struct_def.name.clone(), offsets);
        class_field_info.insert(struct_def.name.clone(), info);
    }
    // 预计算 has_vtable：有继承关系的类需要 vtable
    let mut has_children: std::collections::HashSet<String> = std::collections::HashSet::new();
    for cd in &program.classes {
        if let Some(ref parent) = cd.extends {
            has_children.insert(parent.clone());
        }
    }
    // 构建每个类的完整字段布局（父类字段在前，子类字段在后）
    // 先构建类定义映射
    let class_defs: HashMap<String, &crate::ast::ClassDef> = program.classes.iter()
        .map(|c| (c.name.clone(), c))
        .collect();
    // 递归计算类的字段布局
    fn build_class_fields(
        class_name: &str,
        class_defs: &HashMap<String, &crate::ast::ClassDef>,
        has_children: &std::collections::HashSet<String>,
        cache: &mut HashMap<String, (HashMap<String, u32>, HashMap<String, (u32, Type)>)>,
    ) {
        if cache.contains_key(class_name) { return; }
        let cd = match class_defs.get(class_name) {
            Some(cd) => cd,
            None => return,
        };
        let needs_vtable = cd.extends.is_some() || has_children.contains(class_name);
        let mut offsets = HashMap::new();
        let mut info = HashMap::new();
        let mut offset = if needs_vtable { 4u32 } else { 0u32 };
        // 先添加父类字段
        if let Some(ref parent) = cd.extends {
            build_class_fields(parent, class_defs, has_children, cache);
            if let Some((p_offsets, p_info)) = cache.get(parent) {
                for (name, &off) in p_offsets {
                    offsets.insert(name.clone(), off);
                }
                for (name, val) in p_info {
                    info.insert(name.clone(), val.clone());
                }
                offset = p_offsets.values().copied().max().unwrap_or(offset);
                if let Some(max_entry) = p_info.values().max_by_key(|(o, _)| *o) {
                    offset = max_entry.0 + max_entry.1.size();
                }
            }
        }
        // 再添加自己的字段
        for field in &cd.fields {
            if !offsets.contains_key(&field.name) {
                offsets.insert(field.name.clone(), offset);
                info.insert(field.name.clone(), (offset, field.ty.clone()));
                offset += field.ty.size() as u32;
            }
        }
        cache.insert(class_name.to_string(), (offsets, info));
    }
    let mut field_cache: HashMap<String, (HashMap<String, u32>, HashMap<String, (u32, Type)>)> = HashMap::new();
    for cd in &program.classes {
        build_class_fields(&cd.name, &class_defs, &has_children, &mut field_cache);
    }
    for (name, (offsets, info)) in field_cache {
        class_field_offsets.insert(name.clone(), offsets);
        class_field_info.insert(name, info);
    }

    // 构建"方法名 → 类名"映射，用于 lower_function 时传入类上下文
    let mut method_class_map: HashMap<String, String> = HashMap::new();
    for class_def in &program.classes {
        for method in &class_def.methods {
            method_class_map.insert(method.func.name.clone(), class_def.name.clone());
        }
        let init_name = format!("__{}_init", class_def.name);
        method_class_map.insert(init_name, class_def.name.clone());
    }
    // struct 方法（parser 已转为 "StructName.method" 顶级函数）也加入映射
    let struct_names: std::collections::HashSet<String> = program.structs.iter().map(|s| s.name.clone()).collect();
    for func in &all_funcs {
        if let Some(dot) = func.name.find('.') {
            let prefix = &func.name[..dot];
            if struct_names.contains(prefix) && !method_class_map.contains_key(&func.name) {
                method_class_map.insert(func.name.clone(), prefix.to_string());
            }
        }
    }

    // 注册内建 Option / Result 枚举（若用户未自定义）
    let has_user_option = program.enums.iter().any(|e| e.name == "Option");
    let has_user_result = program.enums.iter().any(|e| e.name == "Result");
    let mut all_enums = program.enums.clone();
    if !has_user_option {
        all_enums.push(crate::ast::EnumDef {
            visibility: crate::ast::Visibility::Public,
            name: "Option".to_string(),
            type_params: vec![],
            constraints: vec![],
            variants: vec![
                crate::ast::EnumVariant { name: "None".to_string(), payload: None },
                crate::ast::EnumVariant { name: "Some".to_string(), payload: Some(Type::Int64) },
            ],
            props: vec![],
            derives_equatable: false,
        });
    }
    if !has_user_result {
        all_enums.push(crate::ast::EnumDef {
            visibility: crate::ast::Visibility::Public,
            name: "Result".to_string(),
            type_params: vec![],
            constraints: vec![],
            variants: vec![
                crate::ast::EnumVariant { name: "Ok".to_string(), payload: Some(Type::Int64) },
                crate::ast::EnumVariant { name: "Err".to_string(), payload: Some(Type::String) },
            ],
            props: vec![],
            derives_equatable: false,
        });
    }

    // 构建函数参数表（含修饰名和原名），用于命名参数默认值补全
    let mut func_params: HashMap<String, Vec<Param>> = HashMap::new();
    for func in &all_funcs {
        let params = func.params.clone();
        let mangled = format!("{}${}", func.name, func.params.len());
        func_params.insert(mangled, params.clone());
        func_params.entry(func.name.clone()).or_insert(params);
    }

    // 构建函数返回类型表
    let mut func_return_types: HashMap<String, crate::ast::Type> = HashMap::new();
    for func in &all_funcs {
        if let Some(ref ret_ty) = func.return_type {
            func_return_types.insert(func.name.clone(), ret_ty.clone());
        }
    }

    // 构建类继承关系图
    let class_extends_map: HashMap<String, String> = program.classes.iter()
        .filter_map(|c| c.extends.as_ref().map(|p| (c.name.clone(), p.clone())))
        .collect();

    // 预计算每个函数中的 lambda 数量，以便正确分配全局 lambda 索引
    let mut lambda_counts: Vec<u32> = Vec::new();
    for func in &all_funcs {
        let mut cnt = 0u32;
        let mut dummy = Vec::new();
        for stmt in &func.body {
            collect_lambdas_from_stmt(stmt, &mut cnt, &mut dummy);
        }
        lambda_counts.push(cnt);
    }

    // 转换所有函数（包含类方法）
    let mut chir_functions = Vec::new();
    let mut global_lambda_offset = 0u32;
    for (fi, func) in all_funcs.iter().enumerate() {
        let current_class_name = method_class_map.get(&func.name).map(|s| s.as_str());
        let lambda_base = global_lambda_offset;
        global_lambda_offset += lambda_counts[fi];
        match lower_function(
            func,
            type_ctx,
            gc_types,
            &func_indices,
            &func_params,
            &struct_field_offsets,
            &class_field_offsets,
            &class_field_info,
            &class_extends_map,
            &func_return_types,
            &all_enums,
            current_class_name,
            lambda_base,
        ) {
            Ok(chir_func) => {
                chir_functions.push(chir_func);
            }
            Err(_e) => {
                // 生成空函数占位，避免索引错位
                let empty_body = crate::chir::CHIRBlock { stmts: vec![], result: None };
                let return_ty = func.return_type.clone().unwrap_or(Type::Unit);
                let return_wasm_ty = match &return_ty {
                    Type::Unit | Type::Nothing => wasm_encoder::ValType::I32,
                    t => gc_types.gc_wasm_ty(t),
                };
                let params: Vec<CHIRParam> = func.params.iter().enumerate().map(|(i, p)| {
                    let wt = gc_types.gc_wasm_ty(&p.ty);
                    CHIRParam { name: p.name.clone(), ty: p.ty.clone(), wasm_ty: wt, local_idx: i as u32 }
                }).collect();
                chir_functions.push(CHIRFunction {
                    name: func.name.clone(), params, return_ty, return_wasm_ty,
                    locals: vec![], body: empty_body,
                    local_wasm_types: std::collections::HashMap::new(),
                });
            }
        }
    }

    // 复制结构体、类、枚举定义
    let structs = program.structs.clone();
    let classes = program.classes.clone();
    let enums = program.enums.clone();

    // 全局变量（暂时为空）
    let globals = Vec::new();

    Ok(CHIRProgram {
        functions: chir_functions,
        structs,
        classes,
        enums,
        globals,
        gc: gc_types.enabled,
        gc_types: gc_types.clone(),
    })
}

/// w31a：递归收集局部函数声明（Stmt::LocalFunc），用于提升为顶级函数。
fn collect_local_funcs_from_stmts(stmts: &[crate::ast::Stmt], out: &mut Vec<Function>) {
    use crate::ast::Stmt;
    for stmt in stmts {
        match stmt {
            Stmt::LocalFunc(f) => {
                out.push(f.clone());
                collect_local_funcs_from_stmts(&f.body, out);
            }
            Stmt::While { body, .. }
            | Stmt::WhileLet { body, .. }
            | Stmt::DoWhile { body, .. }
            | Stmt::For { body, .. }
            | Stmt::Loop { body }
            | Stmt::UnsafeBlock { body } => {
                collect_local_funcs_from_stmts(body, out);
            }
            _ => {}
        }
    }
}

fn collect_lambdas_from_stmt(stmt: &crate::ast::Stmt, counter: &mut u32, out: &mut Vec<Function>) {
    use crate::ast::{Stmt, Expr};
    match stmt {
        Stmt::Let { value, .. } | Stmt::Var { value, .. } => {
            collect_lambdas_from_expr(value, counter, out);
        }
        Stmt::Assign { value, .. } => {
            collect_lambdas_from_expr(value, counter, out);
        }
        Stmt::Expr(e) => collect_lambdas_from_expr(e, counter, out),
        Stmt::Return(Some(e)) => collect_lambdas_from_expr(e, counter, out),
        Stmt::While { cond, body, .. } => {
            collect_lambdas_from_expr(cond, counter, out);
            for s in body { collect_lambdas_from_stmt(s, counter, out); }
        }
        Stmt::DoWhile { body, cond } => {
            for s in body { collect_lambdas_from_stmt(s, counter, out); }
            collect_lambdas_from_expr(cond, counter, out);
        }
        Stmt::For { iterable, body, .. } => {
            collect_lambdas_from_expr(iterable, counter, out);
            for s in body { collect_lambdas_from_stmt(s, counter, out); }
        }
        Stmt::Loop { body, .. } => {
            for s in body { collect_lambdas_from_stmt(s, counter, out); }
        }
        Stmt::UnsafeBlock { body } => {
            for s in body { collect_lambdas_from_stmt(s, counter, out); }
        }
        Stmt::Const { value, .. } => {
            collect_lambdas_from_expr(value, counter, out);
        }
        _ => {}
    }
}

/// 生成一个 `__lambda_N` 顶层函数（按收集顺序编号，与 lower_expr 的 lambda_counter 一致）。
///
/// `ret_override` 是上下文期望的返回类型（如 `Array<T>(n, {λ})` 的元素类型 T）。
/// 返回类型推断优先级：显式标注 > 上下文期望 > 参数类型 > Int64。
/// 未注解形参的 `Type` 只是占位，实际类型由上下文函数类型给出（此处 Array 构造为
/// `(Int64) -> T`，故形参保持 Int64 占位即可）。
fn emit_lambda_function(
    params: &[(String, Type)],
    body: &crate::ast::Expr,
    explicit_ret: Option<Type>,
    ret_override: Option<Type>,
    counter: &mut u32,
    out: &mut Vec<Function>,
) {
    use crate::ast::{Param, Visibility};
    let idx = *counter;
    *counter += 1;
    let lambda_name = format!("__lambda_{}", idx);
    let func_params: Vec<Param> = params.iter().map(|(name, ty)| Param {
        name: name.clone(),
        ty: ty.clone(),
        default: None,
        variadic: false,
        is_named: false,
        is_inout: false,
    }).collect();
    let ret_type = explicit_ret
        .or(ret_override)
        .or_else(|| params.first().map(|(_, ty)| ty.clone()))
        .or(Some(Type::Int64));
    let body_stmt = vec![crate::ast::Stmt::Return(Some(body.clone()))];
    out.push(Function {
        is_unsafe: false,
        is_mut: false,
        is_c_func: false,
        is_const: false,
        visibility: Visibility::Public,
        name: lambda_name,
        type_params: vec![],
        constraints: vec![],
        params: func_params,
        return_type: ret_type,
        throws: None,
        body: body_stmt,
        extern_import: None,
    });
}

/// 收集一次调用/构造调用的实参中的 lambda。
///
/// 特例：`Array<T>(n, { i => ... })` 的构造 lambda 期望签名是 `(Int64) -> T`，
/// 其返回类型必须取元素类型 T，而非未注解形参默认的 Int64。否则 Float64 等
/// 元素类型的 lambda 体（如 `Float64(i) + 0.5`）会被按 Int64 截断后落槽。
fn collect_call_args_with_ctor_hint(
    name: &str,
    args: &[crate::ast::Expr],
    type_args: &Option<Vec<Type>>,
    counter: &mut u32,
    out: &mut Vec<Function>,
) {
    use crate::ast::Expr;
    let ctor_elem_ty = if name == "Array" && args.len() == 2 {
        type_args.as_ref().and_then(|tys| tys.first().cloned())
    } else {
        None
    };
    for (i, a) in args.iter().enumerate() {
        if i == 1 {
            if let (Some(elem_ty), Expr::Lambda { params, return_type, body, .. }) =
                (ctor_elem_ty.as_ref(), a)
            {
                emit_lambda_function(params, body, return_type.clone(), Some(elem_ty.clone()), counter, out);
                collect_lambdas_from_expr(body, counter, out);
                continue;
            }
        }
        collect_lambdas_from_expr(a, counter, out);
    }
}

fn collect_lambdas_from_expr(expr: &crate::ast::Expr, counter: &mut u32, out: &mut Vec<Function>) {
    use crate::ast::Expr;
    match expr {
        Expr::Lambda { params, return_type, body, .. } => {
            emit_lambda_function(params, body, return_type.clone(), None, counter, out);
            collect_lambdas_from_expr(body, counter, out);
        }
        Expr::Binary { left, right, .. } => {
            collect_lambdas_from_expr(left, counter, out);
            collect_lambdas_from_expr(right, counter, out);
        }
        Expr::Unary { expr, .. } => collect_lambdas_from_expr(expr, counter, out),
        Expr::Call { name, args, type_args, .. } => {
            collect_call_args_with_ctor_hint(name, args, type_args, counter, out);
        }
        Expr::MethodCall { object, args, .. } => {
            collect_lambdas_from_expr(object, counter, out);
            for a in args { collect_lambdas_from_expr(a, counter, out); }
        }
        Expr::If { cond, then_branch, else_branch, .. } => {
            collect_lambdas_from_expr(cond, counter, out);
            collect_lambdas_from_expr(then_branch, counter, out);
            if let Some(e) = else_branch { collect_lambdas_from_expr(e, counter, out); }
        }
        Expr::Block(stmts, expr) => {
            for s in stmts { collect_lambdas_from_stmt(s, counter, out); }
            if let Some(e) = expr { collect_lambdas_from_expr(e, counter, out); }
        }
        Expr::Array(elems) | Expr::Tuple(elems) => {
            for e in elems { collect_lambdas_from_expr(e, counter, out); }
        }
        Expr::ConstructorCall { name, args, type_args, .. } => {
            collect_call_args_with_ctor_hint(name, args, type_args, counter, out);
        }
        Expr::StructInit { fields, .. } => {
            for (_, e) in fields { collect_lambdas_from_expr(e, counter, out); }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::{ClassDef, ClassMethod, Expr, FieldDef, Param, Stmt, Visibility};

    fn make_func(name: &str, params: Vec<Param>, body: Vec<Stmt>) -> Function {
        Function {
            is_unsafe: false,
            is_mut: false,
            is_c_func: false,
            is_const: false,
            name: name.to_string(),
            type_params: vec![],
            params,
            return_type: Some(Type::Int64),
            body,
            constraints: vec![],
            visibility: crate::ast::Visibility::Public,
            throws: None,
            extern_import: None,
        }
    }

    fn make_param(name: &str) -> Param {
        Param {
            name: name.to_string(),
            ty: Type::Int64,
            default: None,
            variadic: false,
            is_named: false,
            is_inout: false,
        }
    }

    fn make_program(functions: Vec<Function>) -> crate::ast::Program {
        crate::ast::Program {
            attr_meta: Default::default(),
            package_name: None,
            imports: vec![],
            functions,
            structs: vec![],
            classes: vec![],
            enums: vec![],
            interfaces: vec![],
            extends: vec![],
            type_aliases: vec![],
            constants: vec![],
        }
    }

    #[test]
    fn test_lower_simple_function() {
        let func = make_func("test", vec![], vec![Stmt::Return(Some(Expr::Integer(42)))]);

        let type_ctx = TypeInferenceContext::new();
        let func_indices = HashMap::new();
        let func_params = HashMap::new();
        let struct_offsets = HashMap::new();
        let class_offsets = HashMap::new();
        let class_field_info = HashMap::new();
        let class_extends_map = HashMap::new();

        let func_return_types = HashMap::new();
        let chir_func = lower_function(
            &func,
            &type_ctx,
            &GcTypeMap::default(),
            &func_indices,
            &func_params,
            &struct_offsets,
            &class_offsets,
            &class_field_info,
            &class_extends_map,
            &func_return_types,
            &[],
            None,
            0,
        ).unwrap();

        assert_eq!(chir_func.name, "test");
        assert_eq!(chir_func.return_wasm_ty, wasm_encoder::ValType::I64);
    }

    #[test]
    fn test_lower_function_with_params() {
        let func = make_func(
            "add",
            vec![make_param("a"), make_param("b")],
            vec![Stmt::Return(Some(Expr::Binary {
                op: crate::ast::BinOp::Add,
                left: Box::new(Expr::Var("a".to_string())),
                right: Box::new(Expr::Var("b".to_string())),
            }))],
        );

        let type_ctx = TypeInferenceContext::new();
        let func_indices = HashMap::new();
        let func_params = HashMap::new();
        let struct_offsets = HashMap::new();
        let class_offsets = HashMap::new();
        let class_field_info = HashMap::new();
        let class_extends_map = HashMap::new();

        let func_return_types = HashMap::new();
        let chir_func = lower_function(
            &func,
            &type_ctx,
            &GcTypeMap::default(),
            &func_indices,
            &func_params,
            &struct_offsets,
            &class_offsets,
            &class_field_info,
            &class_extends_map,
            &func_return_types,
            &[],
            None,
            0,
        ).unwrap();

        assert_eq!(chir_func.params.len(), 2);
        assert_eq!(chir_func.params[0].name, "a");
        assert_eq!(chir_func.params[1].name, "b");
    }

    #[test]
    fn test_lower_program() {
        let program = make_program(vec![
            make_func("main", vec![], vec![Stmt::Return(Some(Expr::Integer(0)))])
        ]);

        let chir_program = lower_program(&program).unwrap();

        assert_eq!(chir_program.functions.len(), 1);
        assert_eq!(chir_program.functions[0].name, "main");
    }

    #[test]
    fn test_lower_function_class_method() {
        // Class method with this param and class fields in context
        let this_param = Param {
            name: "this".to_string(),
            ty: Type::Struct("Counter".to_string(), vec![]),
            default: None,
            variadic: false,
            is_named: false,
            is_inout: false,
        };
        let func = make_func(
            "Counter.getN",
            vec![this_param],
            vec![Stmt::Return(Some(Expr::Field {
                object: Box::new(Expr::Var("this".to_string())),
                field: "n".to_string(),
            }))],
        );

        let type_ctx = TypeInferenceContext::new();
        let func_indices = HashMap::new();
        let func_params = HashMap::new();
        let struct_offsets = HashMap::new();
        let mut class_offsets = HashMap::new();
        class_offsets.insert("Counter".to_string(), [("n".to_string(), 8u32)].into_iter().collect());
        let mut class_field_info: HashMap<String, HashMap<String, (u32, Type)>> = HashMap::new();
        let mut info = HashMap::new();
        info.insert("n".to_string(), (8, Type::Int64));
        class_field_info.insert("Counter".to_string(), info);

        let class_extends_map = HashMap::new();
        let func_return_types = HashMap::new();
        let chir_func = lower_function(
            &func,
            &type_ctx,
            &GcTypeMap::default(),
            &func_indices,
            &func_params,
            &struct_offsets,
            &class_offsets,
            &class_field_info,
            &class_extends_map,
            &func_return_types,
            &[],
            Some("Counter"),
            0,
        ).unwrap();

        assert_eq!(chir_func.name, "Counter.getN");
        assert_eq!(chir_func.params[0].name, "this");
    }

    #[test]
    fn test_lower_program_with_class() {
        let class_method_func = make_func(
            "Counter.inc",
            vec![Param {
                name: "this".to_string(),
                ty: Type::Struct("Counter".to_string(), vec![]),
                default: None,
                variadic: false,
                is_named: false,
                is_inout: false,
            }],
            vec![Stmt::Return(Some(Expr::Integer(1)))],
        );
        let class_def = ClassDef {
            visibility: Visibility::default(),
            name: "Counter".to_string(),
            type_params: vec![],
            constraints: vec![],
            is_abstract: false,
            is_sealed: false,
            is_open: false,
            has_decl_attr: false,
            extends: None,
            implements: vec![],
            supertype_args: vec![],
            fields: vec![FieldDef { is_const: false, is_static: false, visibility: crate::ast::Visibility::Public,
                name: "n".to_string(),
                ty: Type::Int64,
                default: None,
                is_mut: true,
                decl_kw: true,
            }],
            init: None,
            deinit: None,
            static_init: None,
            methods: vec![ClassMethod {
                override_: false,
                has_override_kw: false,
                is_static: false,
                is_open: false,
                is_abstract: false,
                has_body: true,
                is_prop_mut: false,
                is_const: false,
                func: class_method_func,
            }],
            inits: vec![],
            primary_ctor_params: vec![],
            primary_ctor_member_flags: vec![],
        };

        let program = crate::ast::Program {
            attr_meta: Default::default(),
            package_name: None,
            imports: vec![],
            functions: vec![make_func("main", vec![], vec![Stmt::Return(Some(Expr::Integer(0)))])],
            structs: vec![],
            classes: vec![class_def],
            enums: vec![],
            interfaces: vec![],
            extends: vec![],
            type_aliases: vec![],
            constants: vec![],
        };

        let chir_program = lower_program(&program).unwrap();
        assert_eq!(chir_program.functions.len(), 2); // main + Counter.inc
        assert!(chir_program.classes.len() == 1);
        assert_eq!(chir_program.classes[0].name, "Counter");
    }

    #[test]
    fn test_lower_program_function_fails_placeholder() {
        // Function that triggers lower error (assign to undefined var) -> Err path
        // lower_program pushes empty placeholder on Err
        use crate::ast::AssignTarget;
        let bad_func = make_func(
            "bad",
            vec![],
            vec![Stmt::Assign {
                target: AssignTarget::Var("__nonexistent_var__".to_string()),
                value: Expr::Integer(0),
            }],
        );
        let program = make_program(vec![bad_func]);
        let chir_program = lower_program(&program).unwrap();
        // Should still succeed (placeholder), function count 1
        assert_eq!(chir_program.functions.len(), 1);
        assert_eq!(chir_program.functions[0].name, "bad");
        assert!(chir_program.functions[0].body.stmts.is_empty());
    }
}
