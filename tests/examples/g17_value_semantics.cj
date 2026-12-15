// 阶段 17b：值语义承载点深拷贝（GC 模式）。
//
// 覆盖「接口静态类型 + struct/枚举实现者」的各值语义承载点：
//   1) Let 绑定           —— 阶段 16a 已落地（同一 helper）；
//   2) 容器字面量元素      —— `Array<I>` 字面量元素（数组元素承载的点）；
//   3) 实参传递           —— struct/枚举值传入接口形参；
//   4) 变量再赋值          —— `var mv: I; mv = Q(12)`；
//   5) 返回值             —— 函数返回接口静态类型。
// 并覆盖 is / as 判型与下转。
//
// 深拷贝仅在 GC 接口原型（proto_iface，env CJWASM_GC_IFACE_PROTO=1）下 emit：
// 接口值装箱只保存底层 struct 对象指针，不拷贝则与源变量共享存储。默认路径 /
// 普通 --gc 的接口仍是线性 i32，沿用既有 alias 行为（字节级门禁，零改动）。
//
// 本示例各承载点均以临时值承接，故默认 / --gc / --gc+proto 三模式输出一致，
// 且与 cjc 一致（校验和 198）。
interface I {
    func val(): Int64
}

struct P <: I {
    var x: Int64
    init(x: Int64) { this.x = x }
    public func val(): Int64 { return x }
}

struct Q <: I {
    var x: Int64
    init(x: Int64) { this.x = x }
    public func val(): Int64 { return x * 10 }
}

// 枚举实现者经「唯一实现者」接口 J 承接（多实现者混合时枚举在默认路径无法
// 按 RTTI 区分，属既有线性派发限制，与本示例的值语义无关）。
interface J {
    func jval(): Int64
}

enum E <: J {
    A | B
    public func jval(): Int64 {
        match (this) {
            case A => 1
            case B => 2
        }
    }
}

func takeI(i: I): Int64 { return i.val() }
func takeJ(j: J): Int64 { return j.jval() }

func makeI(x: Int64): I {
    let p = P(x)
    return p
}

func sumI(a: Array<I>): Int64 {
    var s = 0
    for (e in a) { s = s + e.val() }
    return s
}

func sumJ(a: Array<J>): Int64 {
    var s = 0
    for (e in a) { s = s + e.jval() }
    return s
}

main(): Int64 {
    // 容器字面量元素承载（struct 实现者）
    let arr: Array<I> = [P(3), Q(4), P(5)]
    var r = sumI(arr)                      // 3 + 40 + 5 = 48
    // 实参承载：struct 值传入接口形参
    r = r + takeI(P(9))                    // + 9
    // 返回值承载
    let m = makeI(7)
    r = r + m.val()                        // + 7
    // is / as
    if (m is P) { r = r + 1 }              // + 1
    if (m is Q) { r = r + 100 } else { r = r + 2 }  // + 2
    let op = m as P
    if (let Some(pp) <- op) { r = r + pp.val() }    // + 7
    // 变量再赋值承载
    var mv: I = P(11)
    mv = Q(12)
    r = r + mv.val()                       // + 120
    // 枚举实现者经容器/实参承载
    let aj: Array<J> = [E.A, E.B]
    r = r + sumJ(aj)                       // + 3
    r = r + takeJ(E.A)                     // + 1
    return r                               // 198
}

// 预期输出: 198
