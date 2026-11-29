//! w92a 回归：残留三项（NF8 枚举键 HashMap 迭代 / NF9 多级默认构造链静态自增 /
//! 可选调用 f?(args) 值位置返回 Option<R>）。
//!
//! 覆盖：
//!  1. `for ((k, v) in map)` 的键类型为实现 Hashable 的枚举时，迭代内的
//!     「键仍在表中」判定与取值走 `__hashmap_contains_struct` /
//!     `__hashmap_get_struct`（用户 op_eq），而非按键槽指针身份哈希的通用助手；
//!  2. 每层均有字段默认值的多级默认构造链（Leaf <: Mid <: Base，Base 有 init 体）
//!     进入三态模型：Leaf full → Mid full → Base full，祖先 init 体得以执行；
//!  3. 值消费位置的 `f?(10)` 降低为 Option<R>（Some(值)/None），不再抛
//!     NoneValueException；而直接字段访问基址 `b?(1).v` 仍保持裸值语义（含异常）。

use cjwasm::chir::{lower_program, CHIRFunction, CHIRProgram};

/// 在更大栈上执行 lowering（调试构建默认测试栈仅 2MB，递归 lowering 易溢出）。
fn with_big_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(f)
        .expect("spawn")
        .join()
        .expect("join")
}

fn lower_ok(src: &str) -> CHIRProgram {
    let src = src.to_string();
    with_big_stack(move || {
        let mut program = cjwasm::pipeline::parse_source(&src).expect("parse ok");
        cjwasm::optimizer::optimize_program(&mut program);
        cjwasm::monomorph::monomorphize_program(&mut program);
        lower_program(&program).expect("lower ok")
    })
}

/// 由 CHIR 函数体 debug 文本提取被调函数名（Call 的 func_idx 含 4 个 wasi 导入偏移）。
fn callees_of(p: &CHIRProgram, f: &CHIRFunction) -> Vec<String> {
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

fn func_named<'a>(p: &'a CHIRProgram, name: &str) -> &'a CHIRFunction {
    p.functions
        .iter()
        .find(|f| f.name == name)
        .unwrap_or_else(|| panic!("缺少函数 {}", name))
}

#[test]
fn test_w92a_nf8_map_iter_user_hashable_keys() {
    let p = lower_ok(
        "import std.collection.*\n\
         enum Key <: Hashable & Equatable<Key> {\n\
           | A(Int64)\n\
           | B(Int64, Int64)\n\
           | C\n\
           public func hashCode(): Int64 {\n\
             match (this) {\n\
               case A(x) => x * 31 + 1\n\
               case B(x, y) => x * 131 + y * 7 + 2\n\
               case C => 999\n\
             }\n\
           }\n\
           public operator func ==(other: Key): Bool {\n\
             match ((this, other)) {\n\
               case (A(x), A(y)) => x == y\n\
               case (C, C) => true\n\
               case _ => false\n\
             }\n\
           }\n\
         }\n\
         func sum(m: HashMap<Key, Int64>): Int64 {\n\
           var s = 0\n\
           for ((k, v) in m) { s = s + k.hashCode() }\n\
           return s\n\
         }\n\
         main() { let m = HashMap<Key, Int64>(); println(sum(m)) }",
    );
    let sum = func_named(&p, "sum");
    let dbg = format!("{:?}", sum.body);
    // struct 键路径的 contains/get 均为 3 参调用（map, key, eq_fn 表索引整数）；
    // 通用（指针身份）路径只有 2 参。`sum` 内无 put，故 Integer 实参只可能来自
    // 这一对助手调用（至少 contains + get 两处）。
    let eq_args = dbg.matches("Integer(").count();
    assert!(
        eq_args >= 2,
        "用户 Hashable 键的迭代应携带 eq_fn 整数实参: {}",
        dbg
    );
}

#[test]
fn test_w92a_nf9_default_ctor_chain_static_increment() {
    let p = lower_ok(
        "abstract class Base {\n\
           static var counter = 0\n\
           var baseField = 1\n\
           init() { Base.counter = Base.counter + 1 }\n\
         }\n\
         open class Mid <: Base { var midField = 2 }\n\
         class Leaf <: Mid { var leafField = 3 }\n\
         main() { let l = Leaf(); println(Base.counter) }",
    );
    // 三级链均进入三态模型。
    let leaf_full = func_named(&p, "Leaf.__ctor_full$0");
    let mid_full = func_named(&p, "Mid.__ctor_full$0");
    let base_full = func_named(&p, "Base.__ctor_full$0");
    assert!(
        callees_of(&p, leaf_full).iter().any(|n| n == "Mid.__ctor_full$0"),
        "Leaf full 应调用 Mid full"
    );
    assert!(
        callees_of(&p, mid_full).iter().any(|n| n == "Base.__ctor_full$0"),
        "Mid full 应调用 Base full"
    );
    // Base full 是唯一执行 init 体（static var 自增）的构造体；入口只经 full 调用。
    let entry = func_named(&p, "__Leaf_init");
    assert!(
        callees_of(&p, entry)
            .iter()
            .any(|n| n.starts_with("Leaf.__ctor_full")),
        "__Leaf_init 应调用 Leaf full"
    );
    let base_dbg = format!("{:?}", base_full.body);
    assert!(
        base_dbg.contains("counter") || base_dbg.contains("Global"),
        "Base full 应包含 static var 写入: {}",
        base_dbg
    );
}

#[test]
fn test_w92a_optcall_value_position_returns_option() {
    let p = lower_ok(
        "func add1(x: Int64): Int64 { return x + 1 }\n\
         main() {\n\
           var f: ?(Int64) -> Int64 = Some(add1)\n\
           var g: ?(Int64) -> Int64 = None\n\
           let a = f?(10)\n\
           let b = g?(10)\n\
           println(a.isSome())\n\
           println(b)\n\
         }",
    );
    let main = func_named(&p, "main");
    let dbg = format!("{:?}", main.body);
    assert!(
        !dbg.contains("NoneValueException"),
        "值消费位置 f?(args) 的 None 不应抛 NoneValueException"
    );
    // 结果静态类型为 Option<R>（Some 分支 Some(值)，None 分支 None 盒）。
    assert!(
        dbg.contains("Option("),
        "f?(args) 值位置的降低结果应为 Option<R>: {}",
        dbg
    );
}

#[test]
fn test_w92a_optcall_field_base_keeps_raw_semantics() {
    let p = lower_ok(
        "class Box { var v: Int64 = 0 }\n\
         func makeBox(x: Int64) { Box() }\n\
         main() {\n\
           var b: ?(Int64) -> Box = makeBox\n\
           b?(1).v = 9\n\
           println(\"opt-ok\")\n\
         }",
    );
    let main = func_named(&p, "main");
    let dbg = format!("{:?}", main.body);
    assert!(
        dbg.contains("NoneValueException"),
        "直接字段访问基址 b?(1).v 应保持裸值语义（None 抛异常）"
    );
}
