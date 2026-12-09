use cjwasm::pipeline;
use std::collections::HashSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn print_usage() {
    eprintln!("用法: cjwasm <命令|源文件> [选项]");
    eprintln!();
    eprintln!("命令:");
    eprintln!("  build            读取 cjpm.toml，编译当前工程为 WASM");
    eprintln!("  init <名称>      初始化新的仓颉 WASM 项目");
    eprintln!();
    eprintln!("直接编译:");
    eprintln!("  cjwasm <源文件.cj> [更多文件.cj...] [-o 输出文件.wasm]");
    eprintln!();
    eprintln!("选项:");
    eprintln!("  -o <文件>        指定输出文件名");
    eprintln!("  --use-chir       使用 CHIR 中间表示编译（实验性）");
    eprintln!("  --checked        开启运行时检查（默认开启；对齐 cjc 溢出/越界语义）");
    eprintln!("  --unchecked      关闭运行时检查（依赖 wrap 语义时使用）");
    eprintln!("  --check-packages 多文件编译时校验包结构（同目录单包/路径包名/循环 import/入口唯一）");
    eprintln!("  --require-main   按可执行模块编译：要求顶层存在 main（缺失即报错，11.1.5.1(7)）");
    eprintln!("  --macro-eval     实验性：编译期执行宏包（宿主 wasmtime）；不可用时回退文本展开");
    eprintln!();
    eprintln!("示例:");
    eprintln!("  cjwasm build                       # 编译 cjpm 工程");
    eprintln!("  cjwasm build -o app.wasm            # 指定输出文件");
    eprintln!("  cjwasm build -v                     # 显示详细信息");
    eprintln!("  cjwasm build --use-chir             # 使用 CHIR 路径编译");
    eprintln!("  cjwasm init myproject               # 初始化新项目");
    eprintln!("  cjwasm hello.cj                     # 编译单文件");
    eprintln!("  cjwasm hello.cj -o hello.wasm       # 指定输出文件");
    eprintln!("  cjwasm hello.cj --use-chir          # 使用 CHIR 路径编译");
    eprintln!("  cjwasm main.cj lib.cj -o app.wasm   # 多文件编译");
}

fn main() {
    let args: Vec<String> = env::args().collect();

    if args.len() < 2 {
        print_usage();
        std::process::exit(1);
    }

    match args[1].as_str() {
        "build" => cmd_build(&args[2..]),
        "init" => cmd_init(&args[2..]),
        "-h" | "--help" | "help" => {
            print_usage();
        }
        _ => {
            // 兼容旧行为：直接编译 .cj 文件
            cmd_compile(&args[1..]);
        }
    }
}

// ── build 子命令 ─────────────────────────────────────────────

fn cmd_build(args: &[String]) {
    let mut output: Option<String> = None;
    let mut verbose = false;
    let mut use_chir = true;
    let mut project_dir = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-o" | "--output" => {
                if i + 1 < args.len() {
                    output = Some(args[i + 1].clone());
                    i += 2;
                } else {
                    eprintln!("错误: -o 需要指定输出文件名");
                    std::process::exit(1);
                }
            }
            "-v" | "--verbose" | "-V" => {
                verbose = true;
                i += 1;
            }
            "-p" | "--path" => {
                if i + 1 < args.len() {
                    project_dir = PathBuf::from(&args[i + 1]);
                    i += 2;
                } else {
                    eprintln!("错误: -p 需要指定项目路径");
                    std::process::exit(1);
                }
            }
            "--no-chir" => {
                use_chir = false;
                i += 1;
            }
            "--use-chir" => {
                use_chir = true;
                i += 1;
            }
            "--checked" => {
                // w59a：运行时检查模式（默认开启）。显式 --checked 亦清除 --unchecked。
                unsafe { env::remove_var("CJWASM_UNCHECKED"); env::set_var("CJWASM_CHECKED", "1") };
                i += 1;
            }
            "--unchecked" => {
                // w59a：关闭运行时检查（依赖 wrap 语义时使用）。
                unsafe { env::set_var("CJWASM_UNCHECKED", "1") };
                i += 1;
            }
            "--gc" => {
                // G1：WasmGC 对象模型（叶子类 → GC struct），默认关闭
                unsafe { env::set_var("CJWASM_GC", "1") };
                i += 1;
            }
            "-h" | "--help" => {
                eprintln!("用法: cjwasm build [选项]");
                eprintln!();
                eprintln!("读取 cjpm.toml 配置，编译当前仓颉工程为 WASM。");
                eprintln!();
                eprintln!("选项:");
                eprintln!("  -o, --output <文件>    指定输出文件名");
                eprintln!("  -p, --path <目录>      指定项目目录（默认当前目录）");
                eprintln!("  -v, --verbose          显示详细编译信息");
                eprintln!("  --no-chir              使用旧版代码生成（不经过 CHIR）");
                eprintln!("  --checked              开启运行时检查（默认开启；对齐 cjc 溢出/越界语义）");
                eprintln!("  --unchecked            关闭运行时检查（依赖 wrap 语义时使用）");
                eprintln!("  --gc                   实验性：WasmGC 对象模型（叶子类 → GC struct）");
                eprintln!("  -h, --help             显示帮助");
                std::process::exit(0);
            }
            _ => {
                eprintln!("错误: 未知选项 '{}'", args[i]);
                eprintln!("运行 'cjwasm build --help' 查看帮助");
                std::process::exit(1);
            }
        }
    }

    if !use_chir {
        // SAFETY: 单线程调用，env var 设置后立即 build，结束后清理
        unsafe { env::set_var("NO_CHIR", "1") };
    }

    let opts = cjwasm::cjpm::BuildOptions {
        project_dir,
        output,
        verbose,
    };

    match cjwasm::cjpm::build(&opts) {
        Ok(result) => {
            println!(
                "cjwasm build 成功: {} ({} 个源文件) -> {}",
                result.package_name,
                result.source_files,
                result.output_path.display()
            );
            println!("  大小: {} 字节", result.wasm_size);
        }
        Err(e) => {
            eprintln!("cjwasm build 失败: {}", e);
            std::process::exit(1);
        }
    }
}

// ── init 子命令 ──────────────────────────────────────────────

fn cmd_init(args: &[String]) {
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        eprintln!("用法: cjwasm init <项目名称>");
        eprintln!();
        eprintln!("在当前目录下创建新的仓颉 WASM 项目，生成：");
        eprintln!("  cjpm.toml       项目配置文件");
        eprintln!("  src/main.cj     入口源文件");
        if args.is_empty() {
            std::process::exit(1);
        }
        std::process::exit(0);
    }

    let name = &args[0];
    let project_dir = env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join(name);

    match cjwasm::cjpm::init(&project_dir, name) {
        Ok(()) => {
            println!("项目已创建: {}/", name);
            println!("  cjpm.toml");
            println!("  src/main.cj");
            println!();
            println!("开始使用:");
            println!("  cd {}", name);
            println!("  cjwasm build");
        }
        Err(e) => {
            eprintln!("初始化失败: {}", e);
            std::process::exit(1);
        }
    }
}

// ── 直接编译（兼容旧行为）────────────────────────────────────

fn cmd_compile(args: &[String]) {
    // 解析命令行参数
    let mut input_files: Vec<String> = Vec::new();
    let mut output_path: Option<String> = None;
    let mut use_chir = true;
    // w45a：多文件包结构校验（仅多文件 + 显式请求时启用；默认关闭，保持旧行为）。
    let mut check_packages = false;
    // w46a：可执行模块入口校验（仅显式请求时启用；默认关闭，保持旧行为）。
    let mut require_main = false;
    // w193a：实验性编译期宏执行路径（默认关闭，保持文本展开与 driver 发射不变）。
    let mut macro_eval = false;
    // w221a：单元测试模式（cjc `--test`）。带 @Test/@TestCase 的文件自动生成
    // 运行入口，逐个执行并汇总；无测试声明时与普通编译相同。
    let mut test_mode = false;
    let mut i = 0;
    while i < args.len() {
        if args[i] == "-o" && i + 1 < args.len() {
            output_path = Some(args[i + 1].clone());
            i += 2;
        } else if args[i] == "--test" {
            test_mode = true;
            i += 1;
        } else if args[i] == "--check-packages" {
            check_packages = true;
            i += 1;
        } else if args[i] == "--require-main" {
            require_main = true;
            i += 1;
        } else if args[i] == "--macro-eval" {
            macro_eval = true;
            i += 1;
        } else if args[i] == "--no-chir" {
            use_chir = false;
            i += 1;
        } else if args[i] == "--use-chir" {
            use_chir = true;
            i += 1;
        } else if args[i] == "--checked" {
            // w59a：运行时检查模式（默认开启）。显式 --checked 亦清除 --unchecked。
            unsafe { env::remove_var("CJWASM_UNCHECKED"); env::set_var("CJWASM_CHECKED", "1") };
            i += 1;
        } else if args[i] == "--unchecked" {
            // w59a：关闭运行时检查。
            unsafe { env::set_var("CJWASM_UNCHECKED", "1") };
            i += 1;
        } else if args[i] == "--gc" {
            // G1：WasmGC 对象模型（叶子类 → GC struct），默认关闭
            unsafe { env::set_var("CJWASM_GC", "1") };
            i += 1;
        } else if args[i].ends_with(".wasm") && input_files.len() == 1 && output_path.is_none() {
            output_path = Some(args[i].clone());
            i += 1;
        } else {
            input_files.push(args[i].clone());
            i += 1;
        }
    }

    if macro_eval {
        // 实验路径：wasmtime 不可用时由 enable_from_cli 打印诊断并保持文本展开。
        cjwasm::macro_runtime::enable_from_cli();
    } else {
        // w194a：默认路径允许自动模式——遇到文本展开无法处理的宏体时，若
        // PATH 上有 wasmtime 则走执行路径；缺失/失败时保持原行为。此处不探测，
        // 零开销。
        cjwasm::macro_runtime::allow_auto();
    }

    if !use_chir {
        unsafe { env::set_var("NO_CHIR", "1") };
    }

    if input_files.is_empty() {
        eprintln!("错误: 未指定输入文件");
        std::process::exit(1);
    }

    let output = output_path.unwrap_or_else(|| {
        let stem = Path::new(&input_files[0])
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("output");
        format!("{}.wasm", stem)
    });

    let base_dir = Path::new(&input_files[0])
        .parent()
        .unwrap_or(Path::new("."))
        .to_path_buf();

    let mut units: Vec<(String, cjwasm::ast::Program)> = Vec::new();
    let mut visited = HashSet::new();

    // w60a：清空源码位置旁路表，并记录主源文件路径（未捕获异常栈打印用）。
    cjwasm::chir::srcmap::clear();
    cjwasm::chir::srcmap::set_source_path(&input_files[0]);

    // w82c(a)：显式给出多个输入文件时，逐文件仅做词法+语法解析、合并后统一语义
    // 校验（跨文件类型名可见）；单文件（含其 import 依赖）沿用逐文件校验，避免
    // 把被导入的独立可执行辅助文件里的 `main` 误判为重复定义。
    let multi_explicit = {
        let mut seen_explicit = HashSet::new();
        let mut n = 0usize;
        for file in &input_files {
            let c = Path::new(file)
                .canonicalize()
                .unwrap_or_else(|_| Path::new(file).to_path_buf());
            if seen_explicit.insert(c) {
                n += 1;
            }
        }
        n > 1
    };

    // w158b 二期：显式多文件编译时先收集各文件的宏包定义（`macro package` +
    // `macro M(...) { quote(...) }`），使调用点能跨文件展开兄弟文件里的宏。
    // 必须先于任何 parse（宏模板原文在 strip_quote_contents 后不可得）。
    let macro_defs = if multi_explicit {
        let srcs: Vec<String> = input_files
            .iter()
            .map(|f| std::fs::read_to_string(f).unwrap_or_default())
            .collect();
        let refs: Vec<&str> = srcs.iter().map(|s| s.as_str()).collect();
        cjwasm::parser::collect_macro_defs(&refs)
    } else {
        Default::default()
    };

    for file in &input_files {
        let path = Path::new(file);
        let canonical = path.canonicalize().unwrap_or(path.to_path_buf());
        if visited.contains(&canonical) {
            continue;
        }
        visited.insert(canonical);
        let file_id = units.len();
        let parsed = if multi_explicit {
            pipeline::parse_file_ast_with_macros(file, &macro_defs, file_id)
        } else {
            pipeline::parse_file(file)
        };
        let (prog, _source) = match parsed {
            Ok(r) => r,
            Err(e) => {
                eprintln!("错误 ({}): {}", file, e);
                std::process::exit(1);
            }
        };
        units.push((file.clone(), prog));
    }

    // 自动解析 import 依赖（含 L1 std vendor）
    let vendor_std = pipeline::get_vendor_std_dir(&base_dir);
    let base_dirs = [base_dir.as_path()];
    let mut import_queue = Vec::new();
    for (_, prog) in &units {
        import_queue.extend(pipeline::collect_import_files(
            prog,
            &base_dirs,
            &mut visited,
            vendor_std.as_deref(),
        ));
    }

    while let Some(import_file) = import_queue.pop() {
        let path_str = import_file.to_string_lossy().to_string();
        let file_id = units.len();
        let parsed = if multi_explicit {
            pipeline::parse_file_ast_with_macros(&path_str, &macro_defs, file_id)
        } else {
            pipeline::parse_file(&path_str)
        };
        let (prog, _source) = match parsed {
            Ok(r) => r,
            Err(e) => {
                eprintln!("错误 ({}): {}", path_str, e);
                std::process::exit(1);
            }
        };
        let new_imports = pipeline::collect_import_files(
            &prog,
            &base_dirs,
            &mut visited,
            vendor_std.as_deref(),
        );
        import_queue.extend(new_imports);
        units.push((path_str, prog));
    }

    // w196a：编译期成功中止（14.2.2(21)）。编译单元调用了「宏体执行到
    // `Assert.pass()`/`.pass()`」的宏时，官方语义为：宏展开阶段执行到该处时
    // 编译成功结束，其后的语义检查（含常量除零、类型错误等）不再进行，也不产生
    // 可执行文件。但**语法分析先于宏展开**（cjc 实测：宏调用之前/之后的语法错误
    // 仍使 rc=1，而语义错误被抑制、rc=0）。因此校验点放在全部源文件解析成功之后、
    // 语义校验之前。
    if multi_explicit {
        let invoked = input_files.iter().any(|f| {
            let s = std::fs::read_to_string(f).unwrap_or_default();
            macro_defs.invokes_abort_macro(&s)
        });
        if invoked {
            println!(
                "编译成功 [CHIR]: {} 个文件 -> {}",
                input_files.len(),
                output
            );
            return;
        }
    }

    // w160a：严格宏定义 / 宏包规则校验（14.2.1/14.2.5）——显式多文件编译时，
    // 宏包 aux 与被测文件同处一个编译单元：校验宏定义语法（public/宏名/参数数/
    // 宏体）、宏包 public 规则、跨文件重复签名、同包宏调用与宏包 import 环。
    if units.len() > 1 {
        let macro_srcs: Vec<String> = units
            .iter()
            .map(|(p, _)| std::fs::read_to_string(p).unwrap_or_default())
            .collect();
        let macro_refs: Vec<&str> = macro_srcs.iter().map(|s| s.as_str()).collect();
        if let Err(e) = cjwasm::parser::validate_macro_definitions(&macro_refs) {
            eprintln!("错误: {}", e);
            std::process::exit(1);
        }
    }

    // 6.1.2.2：静态字段初始化顺序是文件内声明顺序语义，按文件独立判定。
    // 显式多文件编译时各文件用 parse_file_ast 仅解析，此处补做逐文件校验。
    if multi_explicit {
        if let Err(e) =
            pipeline::check_static_field_init_order_per_file(units.iter().map(|(_, p)| p))
        {
            eprintln!("错误: {}", e);
            std::process::exit(1);
        }
        // w130b：3.3.2.2(9)/(10) 跨文件初始化依赖环（cjc: file circular dependency）。
        // 顶层/静态字段初始化式跨文件互引导致无法确定初始化顺序时拒收。
        if units.len() > 1 {
            let cyc_errs = pipeline::check_cross_file_initializer_cycles(&units);
            if !cyc_errs.is_empty() {
                for e in &cyc_errs {
                    eprintln!("语义错误: {}", e);
                }
                std::process::exit(1);
            }
        }
    }

    // w86b：多包可见性校验（显式多文件编译时生效；单包/单文件早退，零影响）。
    // 跨包引用非 public 顶层声明、跨包继承/实现 internal 或 sealed 类型应被拒绝。
    if multi_explicit && units.len() > 1 {
        let vis_errs = pipeline::check_cross_package_visibility(&units);
        if !vis_errs.is_empty() {
            for e in &vis_errs {
                eprintln!("语义错误: {}", e);
            }
            std::process::exit(1);
        }
    }

    // w203a：同包跨文件 private 顶层声明不可见（3.1(4)/11.1.3：private 顶层声明
    // 仅在所在文件可见）。此前该判定只在 --check-packages 路径下运行，普通多文件
    // 显式编译（11 章 complex-main 负例的默认路径）漏判，故此处无条件启用。
    if multi_explicit && units.len() > 1 {
        let priv_errs = pipeline::check_cross_file_private_top_level(&units);
        if !priv_errs.is_empty() {
            for e in &priv_errs {
                eprintln!("语义错误: {}", e);
            }
            std::process::exit(1);
        }
        let member_errs = pipeline::check_cross_file_private_member_typed(&units);
        if !member_errs.is_empty() {
            for e in &member_errs {
                eprintln!("语义错误: {}", e);
            }
            std::process::exit(1);
        }
        let unimported_errs = pipeline::check_cross_package_unimported_usage(&units);
        if !unimported_errs.is_empty() {
            for e in &unimported_errs {
                eprintln!("语义错误: {}", e);
            }
            std::process::exit(1);
        }
        let import_missing = pipeline::check_unresolved_import_strict(&units);
        if !import_missing.is_empty() {
            for e in &import_missing {
                eprintln!("语义错误: {}", e);
            }
            std::process::exit(1);
        }
    }

    // w164a：import 符号表门禁（多文件显式编译，合并前）。
    // 包 → public 导出声明集（含 public import 别名）与每包独立重载集：
    // - 通配 import 指向已声明包时，未定义标识符逐标识符判定（a11_02）；
    // - 显式导入项须在目标包真实存在（大小写/拼写不符可判定面，a10_03）；
    // - 限定包名 p.f(...) 的每包重载决议（a10_02）。
    // 未知包（std/utils/...）的通配 import 仍整体跳过，保证正例零回退。
    if multi_explicit && units.len() > 1 {
        let import_errs = pipeline::check_import_symbol_table(&units);
        if !import_errs.is_empty() {
            for e in &import_errs {
                eprintln!("语义错误: {}", e);
            }
            std::process::exit(1);
        }
    }

    // w45a：多文件包结构校验（仅多文件 + --check-packages 时启用）。
    // 覆盖 11 章多文件负例的包规则，单文件/默认调用零影响。
    if check_packages && units.len() > 1 {
        let errs = pipeline::check_multi_file_packages(&units);
        if !errs.is_empty() {
            for e in &errs {
                eprintln!("语义错误: {}", e);
            }
            std::process::exit(1);
        }
    }

    // w100c：合并前收集「≥2 个不同包都声明」的顶层名，供合并后的重复/冲突判定
    // 按包分组放行（仅当主包自身也声明该名时放行，见 validate_program_with_cross_package）。
    // w157c：放行范围再细化——主包未声明该名时，若主包经由包限定访问（`p1.f()`）且
    // 未裸引用该名、或根本未引用且 import 确实覆盖声明包，同样放行（依赖包间同名
    // 声明属独立命名空间）；裸绑定/裸引用的名字仍保留重定义判据，避免歧义负例误放行。
    let cross_pkg_owners = if multi_explicit && units.len() > 1 {
        pipeline::cross_package_owners(units.iter().map(|(_, p)| p))
    } else {
        std::collections::HashMap::new()
    };
    let cross_pkg_names: HashSet<String> = cross_pkg_owners.keys().cloned().collect();
    // w100c：主包（首个输入文件 = 上送测试包）的顶层声明名。
    let mut primary_decl_names = if multi_explicit && units.len() > 1 {
        units
            .first()
            .map(|(_, p)| pipeline::top_level_decl_names(p))
            .unwrap_or_default()
    } else {
        HashSet::new()
    };
    // w162b：主包本地声明 ∩ 跨包同名——这些名字在主包内遮蔽依赖包同名绑定
    // （3.2.4(1)）。
    let primary_shadowed: HashSet<String> = cross_pkg_names
        .intersection(&primary_decl_names)
        .cloned()
        .collect();
    // w162b：3.1(3) 顶层重名冲突的豁免集。主包声明并遮蔽的名字，以及主包从未
    // 裸/限定引用的跨包同名（独立命名空间、无歧义使用）不构成合并冲突；主包裸
    // 引用且来源歧义的跨包同名（如 a12 的 `Pkga()`）仍保留冲突判据。
    let mut collision_skip: HashSet<String> = HashSet::new();
    if multi_explicit && units.len() > 1 {
        if let Some((_, primary)) = units.first() {
            let (bare_refs, qualified_refs) = cjwasm::sema::collect_name_refs(primary);
            for name in &cross_pkg_names {
                if primary_shadowed.contains(name)
                    || (!bare_refs.contains(name) && !qualified_refs.contains(name))
                {
                    collision_skip.insert(name.clone());
                }
            }
            for (name, pkgs) in &cross_pkg_owners {
                // `main` 入口不参与折叠（多包各有入口时仍按入口唯一性处理）。
                if name == "main" || primary_decl_names.contains(name) {
                    continue;
                }
                // 主包 import 实际覆盖了哪些声明包：裸引用只有在**仅一个**声明包可见时
                // 才无歧义（多包可见时裸调用确有歧义，保留重定义判据）。
                let covered: Vec<&String> = pkgs
                    .iter()
                    .filter(|p| pipeline::imports_cover_package(primary, p))
                    .collect();
                let routed = if bare_refs.contains(name) {
                    covered.len() == 1
                } else {
                    qualified_refs.contains(name) || !covered.is_empty()
                };
                if routed {
                    primary_decl_names.insert(name.clone());
                }
            }
        }
    }

    // w158c：跨包同名且签名相同的枚举在合并前去重（扁平合并无包命名空间；
    // cjc 实测接受两个包各自声明同形 enum 并由主包 import/限定使用）。只折叠
    // 已被上方路由分析放行的名字，歧义裸引用（多包可见）保持拒收。
    if multi_explicit && units.len() > 1 {
        pipeline::dedupe_cross_package_identical_enums(&mut units, &primary_decl_names);
    }

    // w134a：合并前收集各文件的包声明名（merge_programs 只保留首个 package_name，
    // 逐文件包名会丢失；包限定构造归一变需要「完整名/末段名」集合）。
    let declared_packages: HashSet<String> = if multi_explicit {
        units
            .iter()
            .filter_map(|(_, p)| p.package_name.clone())
            .collect()
    } else {
        HashSet::new()
    };

    let mut program = if units.len() == 1 {
        units.into_iter().next().unwrap().1
    } else {
        let file_count = units.len();
        eprintln!("合并 {} 个文件...", file_count);
        pipeline::merge_programs(units.into_iter().map(|(_, p)| p).collect())
    };

    // w134a：包限定构造 `pkg.Type()` 归一（多文件显式编译，合并后、语义校验前）。
    if multi_explicit && !declared_packages.is_empty() {
        pipeline::resolve_package_qualified_ctors(&mut program, &declared_packages);
    }

    // w162b：`import p.f as g` 的重命名函数并入顶层重载集（11.1.3.2(6)）。
    if multi_explicit {
        pipeline::materialize_import_function_aliases(&mut program);
    }

    // w82c(a)：仅在显式多文件编译时对合并后的程序统一做语义校验。
    if multi_explicit {
        if let Err(e) = pipeline::finalize_program_with_cross_package(
            &mut program,
            &cross_pkg_names,
            &primary_decl_names,
            &collision_skip,
        ) {
            eprintln!("错误 ({}): {}", input_files[0], e);
            std::process::exit(1);
        }
    }

    // w46a：可执行模块入口校验（仅 --require-main 时启用）。
    // 对应 11.1.5.1(7)：以可执行方式编译的包若顶层没有 main，cjc 报 "'main' is missing"。
    if require_main {
        let has_main = program
            .functions
            .iter()
            .any(|f| f.name == "main" && f.extern_import.is_none());
        if !has_main {
            eprintln!("语义错误: 'main' is missing（11.1.5.1(7)：构建可执行模块要求顶层 main）");
            std::process::exit(1);
        }
    }

    // w30c：跨文件包的 private 成员访问（单文件编译兜底，仅辅助包确有 private 成员时触发）。
    let cross_errs = pipeline::check_cross_file_private_member_access(&base_dir, &input_files, &program);
    if !cross_errs.is_empty() {
        for e in &cross_errs {
            eprintln!("语义错误: {}", e);
        }
        std::process::exit(1);
    }

    // w221a：测试运行入口注入（--test，或存在 @Test 声明且无 main 的测试文件）。
    let has_test_decls = !program.attr_meta.test_classes.is_empty()
        || !program.attr_meta.test_functions.is_empty();
    let has_main = program
        .functions
        .iter()
        .any(|f| f.name == "main" && f.extern_import.is_none());
    if has_test_decls && (test_mode || !has_main) {
        // 测试模式下 cjc 不执行用户 main，仅运行测试用例。
        if test_mode {
            program.functions.retain(|f| f.name != "main" || f.extern_import.is_some());
        }
        unsafe { env::set_var("CJWASM_TEST_MODE", "1") };
        inject_test_main(&mut program);
    }

    cjwasm::optimizer::optimize_program(&mut program);
    cjwasm::monomorph::monomorphize_program(&mut program);

    let wasm = if use_chir {
        match cjwasm::chir::lower_program(&program) {
            Ok(mut chir_program) => {
                if env::var("NO_CHIR_OPT").is_err() {
                    cjwasm::chir::optimize::optimize_chir(&mut chir_program);
                }
                let mut codegen = cjwasm::codegen::chir_codegen::CHIRCodeGen::new();
                codegen.generate(&chir_program)
            }
            Err(e) => {
                eprintln!("CHIR 转换失败: {}", e);
                std::process::exit(1);
            }
        }
    } else {
        let mut codegen = cjwasm::codegen::CodeGen::new();
        codegen.compile(&program)
    };

    match fs::write(&output, &wasm) {
        Ok(_) => {
            let files_desc = if input_files.len() > 1 {
                format!("{} 个文件", input_files.len())
            } else {
                input_files[0].clone()
            };
            let backend = if use_chir { " [CHIR]" } else { "" };
            println!("编译成功{}: {} -> {}", backend, files_desc, output);
            println!("  大小: {} 字节", wasm.len());
        }
        Err(e) => {
            eprintln!("错误: 无法写入文件 '{}': {}", output, e);
            std::process::exit(1);
        }
    }
}

// ── w221a：单元测试运行入口生成 ──────────────────────────────
//
// 程序含 `@Test` 类（或顶层 `@Test` 函数）时，生成一个 `main`：逐个实例化测试类
// （每类一个实例，与 cjc 一致）、按声明顺序执行每个 `@TestCase`；失败用例不中断
// 其余用例；最后输出逐个用例结果与汇总。失败通过 `AssertException` 传播，由此处
// 的 per-用例 try/catch 捕获并继续。输出格式对齐 cjc 的要点（TCS/CASE/Summary）。
fn inject_test_main(program: &mut cjwasm::ast::Program) {
    use cjwasm::ast::*;

    let test_classes = program.attr_meta.test_classes.clone();
    if std::env::var("CJWASM_TEST_DEBUG").is_ok() {
        eprintln!("[test-debug] classes={:?} funcs={:?}", test_classes, program.attr_meta.test_functions);
    }
    let test_funcs = program.attr_meta.test_functions.clone();

    let println_stmt = |s: String| -> Stmt {
        Stmt::Expr(Expr::Call {
            name: "println".to_string(),
            type_args: None,
            args: vec![Expr::String(s)],
            named_args: vec![],
        })
    };
    let incr = |name: &str| -> Stmt {
        Stmt::Assign {
            target: AssignTarget::Var(name.to_string()),
            value: Expr::Binary {
                op: BinOp::Add,
                left: Box::new(Expr::Var(name.to_string())),
                right: Box::new(Expr::Integer(1)),
            },
        }
    };

    let mut body: Vec<Stmt> = vec![
        Stmt::Var {
            pattern: Pattern::Binding("__cjwasm_passed".to_string()),
            ty: Some(Type::Int64),
            value: Expr::Integer(0),
        },
        Stmt::Var {
            pattern: Pattern::Binding("__cjwasm_failed".to_string()),
            ty: Some(Type::Int64),
            value: Expr::Integer(0),
        },
    ];

    // 单个用例：try { call; passed++ } catch { failed++ }，失败不中断后续用例。
    let case_stmt = |call: Expr, label: String| -> Stmt {
        let pass_body = vec![
            Stmt::Expr(call),
            println_stmt(format!("[ PASSED ] CASE: {}", label)),
            incr("__cjwasm_passed"),
        ];
        let fail_body = vec![
            println_stmt(format!("[ FAILED ] CASE: {}", label)),
            incr("__cjwasm_failed"),
        ];
        // 无类型 catch 捕获一切异常（含未被 Exception 层级覆盖的 std 异常），
        // 保证任一用例失败/异常都不影响其余用例。
        Stmt::Expr(Expr::TryBlock {
            resources: vec![],
            body: pass_body.clone(),
            catch_var: Some("__cjwasm_e".to_string()),
            catch_type: None,
            catch_types: vec![],
            catch_body: fail_body.clone(),
            catch_clauses: vec![CatchClause {
                var: Some("__cjwasm_e".to_string()),
                types: vec![],
                body: fail_body,
            }],
            finally_body: None,
        })
    };

    let mut t_idx = 0usize;
    for (class, methods) in &test_classes {
        if methods.is_empty() {
            continue;
        }
        body.push(println_stmt(format!("TCS: {}, RESULT:", class)));
        let inst = format!("__cjwasm_t{}", t_idx);
        t_idx += 1;
        // 每类一个实例（cjc 实测同一测试类各用例共享实例字段状态）。
        body.push(Stmt::Let {
            pattern: Pattern::Binding(inst.clone()),
            ty: None,
            value: Expr::ConstructorCall {
                name: class.clone(),
                type_args: None,
                args: vec![],
                named_args: vec![],
            },
        });
        for m in methods {
            let call = Expr::MethodCall {
                object: Box::new(Expr::Var(inst.clone())),
                method: m.clone(),
                args: vec![],
                named_args: vec![],
                type_args: None,
                optional: false,
            };
            body.push(case_stmt(call, m.clone()));
        }
    }

    for f in &test_funcs {
        body.push(println_stmt(format!("TCS: TestCase_{}, RESULT:", f)));
        let call = Expr::Call {
            name: f.clone(),
            type_args: None,
            args: vec![],
            named_args: vec![],
        };
        body.push(case_stmt(call, f.clone()));
    }

    body.push(println_stmt("Summary: TOTAL: __TOTAL__".to_string()));
    // 汇总行用插值输出实际数字。
    body.pop();
    body.push(Stmt::Expr(Expr::Call {
        name: "println".to_string(),
        type_args: None,
        named_args: vec![],
        args: vec![Expr::Interpolate(vec![
            InterpolatePart::Literal("Summary: TOTAL: ".to_string()),
            InterpolatePart::Expr(Box::new(Expr::Binary {
                op: BinOp::Add,
                left: Box::new(Expr::Var("__cjwasm_passed".to_string())),
                right: Box::new(Expr::Var("__cjwasm_failed".to_string())),
            })),
        ])],
    }));
    body.push(Stmt::Expr(Expr::Call {
        name: "println".to_string(),
        type_args: None,
        named_args: vec![],
        args: vec![Expr::Interpolate(vec![
            InterpolatePart::Literal("PASSED: ".to_string()),
            InterpolatePart::Expr(Box::new(Expr::Var("__cjwasm_passed".to_string()))),
            InterpolatePart::Literal(", FAILED: ".to_string()),
            InterpolatePart::Expr(Box::new(Expr::Var("__cjwasm_failed".to_string()))),
        ])],
    }));
    // 末行给出无数字的总判定，便于系统测试按文本比对（cjc 无此行）。
    body.push(Stmt::Expr(Expr::If {
        cond: Box::new(Expr::Binary {
            op: BinOp::Eq,
            left: Box::new(Expr::Var("__cjwasm_failed".to_string())),
            right: Box::new(Expr::Integer(0)),
        }),
        then_branch: Box::new(Expr::Block(
            vec![println_stmt("OK".to_string())],
            None,
        )),
        else_branch: Some(Box::new(Expr::Block(
            vec![println_stmt("FAILED".to_string())],
            None,
        ))),
    }));
    // 返回失败用例数（0 = 全部通过），便于系统测试/CI 用退出值判定。
    body.push(Stmt::Return(Some(Expr::Var("__cjwasm_failed".to_string()))));

    program.functions.push(Function {
        visibility: Visibility::Internal,
        name: "main".to_string(),
        type_params: vec![],
        constraints: vec![],
        params: vec![],
        return_type: Some(Type::Int64),
        throws: None,
        body,
        extern_import: None,
        is_const: false,
        is_unsafe: false,
        is_c_func: false,
        is_mut: false,
    });
}
