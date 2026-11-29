//! w91c 回归：构造函数 this()/super() 三态模型、局部函数返回类型（调用形态）、
//! 属性 setter 返回类型、泛型 extension 约束、HashMap.removeIf。
//!
//! 覆盖：
//!  1. `init` 合成 `__C_init`（入口）+ `C.__ctor_full` + `C.__ctor_tail`，入口不再
//!     直接执行 init 体，`this()` 委派为对目标 tail 的直接调用（非 call_indirect）；
//!  2. 无自有 init 的子类默认构造经隐式 `super()` 执行父类 `__ctor_full`；
//!  3. `func f() { return g() }`（局部函数返回调用值）推断为 Int64（此前判 Unit
//!     → 函数体返回值残留栈 → 非法 wasm）；
//!  4. setter 体 `return 非 Unit` 被拒绝（NF5）；
//!  5. 泛型 extension 约束不满足的成员调用被拒绝（NF6）；
//!  6. HashMap.removeIf 降低为键快照 + 谓词循环（含 CallIndirect）。

use cjwasm::chir::lower_program;

fn lower_ok(src: &str) -> cjwasm::chir::CHIRProgram {
    let mut program = cjwasm::pipeline::parse_source(src).expect("parse ok");
    cjwasm::optimizer::optimize_program(&mut program);
    cjwasm::monomorph::monomorphize_program(&mut program);
    lower_program(&program).expect("lower ok")
}

fn debug_of(p: &cjwasm::chir::CHIRProgram, name: &str) -> String {
    let f = p
        .functions
        .iter()
        .find(|f| f.name == name)
        .unwrap_or_else(|| panic!("缺少函数 {}", name));
    format!("{:?}", f.body)
}

/// CHIR 的 Call 只记 `func_idx`；本文件固定 4 个 wasi 导入，故第 i 个用户函数
/// 的 wasm 索引为 4+i。从函数体 debug 文本提取被调索引并解析为函数名。
fn callees_of(p: &cjwasm::chir::CHIRProgram, f: &cjwasm::chir::CHIRFunction) -> Vec<String> {
    let dbg = format!("{:?}", f.body);
    let mut out = Vec::new();
    let mut rest = dbg.as_str();
    while let Some(pos) = rest.find("func_idx: ") {
        let tail = &rest[pos + "func_idx: ".len()..];
        let digits: String = tail.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(idx) = digits.parse::<u32>() {
            if idx >= 4 {
                if let Some(f) = p.functions.get((idx - 4) as usize) {
                    out.push(f.name.clone());
                }
            }
        }
        rest = tail;
    }
    out
}

#[test]
fn test_w91c_ctor_delegation_model() {
    let p = lower_ok(
        "class C {\n\
           var x: Int64\n\
           init() { x = 1 }\n\
           init(a: Int64) { this(); x = x + a }\n\
         }\n\
         main() { println(C(5).x) }",
    );
    let names: Vec<&str> = p.functions.iter().map(|f| f.name.as_str()).collect();
    assert!(
        names.iter().any(|n| n.contains(".__ctor_full")),
        "应合成 full 构造体: {:?}",
        names
    );
    assert!(
        names.iter().any(|n| n.contains(".__ctor_tail")),
        "应合成 tail 构造体: {:?}",
        names
    );
    // 入口 __C_init 只调用 full，不再内联 init 体（不含 call_indirect）。
    let entries: Vec<&cjwasm::chir::CHIRFunction> = p
        .functions
        .iter()
        .filter(|f| f.name == "__C_init")
        .collect();
    assert_eq!(entries.len(), 2, "两个构造重载各一个入口");
    let mut entry_callees: Vec<String> = Vec::new();
    for e in entries {
        let dbg = format!("{:?}", e.body);
        assert!(!dbg.contains("CallIndirect"), "入口不得残留 call_indirect: {}", dbg);
        entry_callees.extend(callees_of(&p, e));
    }
    assert!(
        entry_callees.iter().any(|n| n.contains("__ctor_full")),
        "入口应调用 full: {:?}",
        entry_callees
    );
    // this() 委派应为对同类 tail 的直接调用（1 参构造 init(a) → ordinal 1）。
    let tail = p
        .functions
        .iter()
        .find(|f| f.name.contains("__ctor_tail$1"))
        .expect("1 参构造的 tail 函数");
    let dbg = format!("{:?}", tail.body);
    assert!(!dbg.contains("CallIndirect"), "this() 委派不得为 call_indirect: {}", dbg);
    let callees = callees_of(&p, tail);
    assert!(
        callees.iter().any(|n| n.contains("__ctor_tail")),
        "this() 应委派到同类 tail: {:?}",
        callees
    );
}

#[test]
fn test_w91c_default_ctor_implicit_super_runs_parent_init() {
    let p = lower_ok(
        "open class A {\n\
           init() { println(\"A.init\") }\n\
         }\n\
         class B <: A {}\n\
         main() { B() }",
    );
    let names: Vec<&str> = p.functions.iter().map(|f| f.name.as_str()).collect();
    assert!(names.contains(&"__B_init"), "无自有 init 的子类应合成默认构造: {:?}", names);
    assert!(
        names.iter().any(|n| n.contains("A.__ctor_full")),
        "父类应合成 full 构造体: {:?}",
        names
    );
    let bfull = p
        .functions
        .iter()
        .find(|f| f.name.starts_with("B.__ctor_full"))
        .expect("B.__ctor_full");
    let callees = callees_of(&p, bfull);
    assert!(
        callees.iter().any(|n| n.contains("A.__ctor_full")),
        "默认构造 full 应经隐式 super 调用父类 full: {:?}",
        callees
    );
}

#[test]
fn test_w91c_localfn_return_call_value_inferred() {
    let p = lower_ok(
        "func g(): Int64 { 13 }\n\
         class A {\n\
           var y: Int64\n\
           init() {\n\
             func f() { return g() }\n\
             y = f()\n\
           }\n\
         }\n\
         main() { println(A().y) }",
    );
    let lf = p
        .functions
        .iter()
        .find(|f| f.name.starts_with("__localfn_"))
        .expect("应生成局部函数合成体");
    assert_eq!(
        lf.return_ty,
        cjwasm::ast::Type::Int64,
        "局部函数 `return g()` 应推断为 Int64（此前 Unit → 非法 wasm）"
    );
}

#[test]
fn test_w91c_setter_non_unit_return_rejected() {
    let src = "class C {\n\
                 mut prop p: Int64 {\n\
                   get() { 1 }\n\
                   set(v) { return 5 }\n\
                 }\n\
               }\n\
               main() { println(\"x\") }";
    let err = cjwasm::pipeline::compile_source_to_wasm(src)
        .expect_err("setter 返回非 Unit 应被拒绝");
    let msg = format!("{}", err);
    assert!(
        msg.contains("Unit") || msg.contains("返回类型不匹配"),
        "错误信息应指出返回类型不匹配: {}",
        msg
    );
}

#[test]
fn test_w91c_generic_extend_constraint_rejected() {
    let src = "interface I { func v(): Int64 }\n\
               class NoI {}\n\
               extend<T> Array<T> where T <: I {\n\
                 func firstVal(): Int64 { this[0].v() }\n\
               }\n\
               main() { let a = [NoI()]\n println(a.firstVal()) }";
    let err = cjwasm::pipeline::compile_source_to_wasm(src)
        .expect_err("约束不满足的泛型扩展成员调用应被拒绝");
    let msg = format!("{}", err);
    assert!(
        msg.contains("not a member"),
        "错误信息应为 not a member: {}",
        msg
    );
}

#[test]
fn test_w91c_hashmap_remove_if_lowered() {
    let p = lower_ok(
        "main() {\n\
           let m = HashMap<String, Int64>()\n\
           m[\"a\"] = 1\n\
           m.removeIf({k, v => v > 0})\n\
           println(m.size)\n\
         }",
    );
    let dbg = debug_of(&p, "main");
    // 键快照 + 逐键谓词循环：应出现 While 与 3 实参 call_indirect（env,k,v）。
    assert!(dbg.contains("While"), "removeIf 应降低为键遍历循环: {}", dbg);
    assert!(dbg.contains("CallIndirect"), "removeIf 谓词应为间接调用: {}", dbg);
}
