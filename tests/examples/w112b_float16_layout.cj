// w112b 回归：Float16 结构体字段布局宽度（WASM 存储为 f32，布局必须按 4 字节）
// 此前按 2 字节计算偏移：Float16 字段后紧跟其它字段时 f32.store 重叠，读回 0.0。
import std.deriving.*

struct F16First {
    let f: Float16
    let g: Float32
    let tail: Int64
    init(f: Float16, g: Float32, tail: Int64) {
        this.f = f
        this.g = g
        this.tail = tail
    }
}

struct F16Second {
    let head: Int64
    let f: Float16
    init(head: Int64, f: Float16) {
        this.head = head
        this.f = f
    }
}

@Derive[ToString]
struct DerivedF16 {
    let a: Float16
    let b: Float32
    init(a: Float16, b: Float32) {
        this.a = a
        this.b = b
    }
}

main(): Int64 {
    let a = F16First(0.5f16, 0.25f32, 9)
    let b = F16Second(3, 1.5f16)
    let d = DerivedF16(0.5f16, 0.25f32)
    println("${a.f} ${a.g} ${a.tail}")
    println("${b.head} ${b.f}")
    println(d.toString())
    if (a.f == 0.5f16 && a.g == 0.25f32 && a.tail == 9 && b.f == 1.5f16) {
        return 42
    }
    return 0
}
// 预期输出: 42
