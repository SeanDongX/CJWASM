// w136c 探底 LIV 回归示例：String 多字节面 + 构造器默认值面
// 预期 stdout（cjc 1.0.5 实测，逐字节一致）：
// 中文 6 4 5
// a中 文 a中
// Some(97) Some(228) Some(184) None None
// [a, 中, 😀] a/中/😀/
// 中 20013 Ordering.LT Ordering.LT Ordering.EQ
// EXC EXC 􏿿 A
// 5 6 5 100
// 15 5
main() {
    // String 多字节：size 按 UTF-8 字节
    let s = "中文"
    print("${s} ${s.size} ${"😀".size} ${"a中b".size}\n")
    // 区间切片按字节偏移
    let t = "a中文b"
    print("${t[0..4]} ${t[4..7]} ${t[..4]}\n")
    // get(i): Option<UInt8>，越界/负下标 None
    let g: Option<UInt8> = "abc".get(0)
    print("${g} ${"中".get(0)} ${"中".get(1)} ${"abc".get(3)} ${"abc".get(-1)}\n")
    // Rune 解码与迭代
    let u = "a中😀"
    println(u.toRuneArray())
    for (r in u.runes()) {
        print("${r}/")
    }
    print("\n")
    // Rune 构造/往返/比较
    let r = Rune(0x4E2D)
    print("${r} ${UInt32(r)} ${r.compare(Rune(0x4E2E))} ${r.compare(Rune(0x4E30))} ${r.compare(Rune(0x4E2D))}\n")
    // 运行期 Rune 值域校验
    print("${runeProbe(0x110000)} ${runeProbe(0xD800)} ${runeProbe(0x10FFFF)} ${runeProbe(65)}\n")
    // 构造器默认命名参 + 默认值引用前面的形参
    let p = Pair()
    let p2 = Pair(b: 100)
    print("${p.a} ${p.b} ${p2.a} ${p2.b}\n")
    // 类构造器默认参 + super 转发
    let d = Derived(m: 5)
    print("${d.n} ${d.m}\n")
}

func runeProbe(x: UInt32): String {
    try {
        return Rune(x).toString()
    } catch (e: Exception) {
        return "EXC"
    }
}

struct Pair {
    var a: Int64
    var b: Int64
    init(a!: Int64 = 5, b!: Int64 = a + 1) {
        this.a = a
        this.b = b
    }
}

open class Base {
    var n: Int64
    init(n!: Int64 = 1) {
        this.n = n
    }
}

class Derived <: Base {
    var m: Int64
    init(m!: Int64 = 2) {
        super(n: m + 10)
        this.m = m
    }
}
