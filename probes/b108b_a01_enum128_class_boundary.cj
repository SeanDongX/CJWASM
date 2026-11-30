// b108b_a01: 方案 A 边界 — class type-id 首个类 = 128 (= ENUM_DISC_LIMIT)，
// 同一接口的带载荷枚举恰有 128 个变体（判别值 0..127，span == LIMIT 仍启用
// 枚举分支）。class id 128 与判别上界 127 相邻但不相交。
interface I {
    func f(): Int64
}

class BC <: I {
    BC(let v: Int64) {}
    public func f(): Int64 { return v * 10 }
}

enum Big <: I {
    | V0
    | V1
    | V2
    | V3
    | V4
    | V5
    | V6
    | V7
    | V8
    | V9
    | V10
    | V11
    | V12
    | V13
    | V14
    | V15
    | V16
    | V17
    | V18
    | V19
    | V20
    | V21
    | V22
    | V23
    | V24
    | V25
    | V26
    | V27
    | V28
    | V29
    | V30
    | V31
    | V32
    | V33
    | V34
    | V35
    | V36
    | V37
    | V38
    | V39
    | V40
    | V41
    | V42
    | V43
    | V44
    | V45
    | V46
    | V47
    | V48
    | V49
    | V50
    | V51
    | V52
    | V53
    | V54
    | V55
    | V56
    | V57
    | V58
    | V59
    | V60
    | V61
    | V62
    | V63
    | V64
    | V65
    | V66
    | V67
    | V68
    | V69
    | V70
    | V71
    | V72
    | V73
    | V74
    | V75
    | V76
    | V77
    | V78
    | V79
    | V80
    | V81
    | V82
    | V83
    | V84
    | V85
    | V86
    | V87
    | V88
    | V89
    | V90
    | V91
    | V92
    | V93
    | V94
    | V95
    | V96
    | V97
    | V98
    | V99
    | V100
    | V101
    | V102
    | V103
    | V104
    | V105
    | V106
    | V107
    | V108
    | V109
    | V110
    | V111
    | V112
    | V113
    | V114
    | V115
    | V116
    | V117
    | V118
    | V119
    | V120
    | V121
    | V122
    | V123
    | V124
    | V125
    | V126
    | V127(Int64)
    public func f(): Int64 {
        match (this) {
            case V0 => 1
            case V64 => 64
            case V127(x) => x + 1000
            case _ => 999
        }
    }
}

main() {
    let a: I = Big.V0
    let b: I = Big.V64
    let c: I = Big.V127(7)
    let d: I = BC(3)
    let e: I = Big.V126
    println(a.f())
    println(b.f())
    println(c.f())
    println(d.f())
    println(e.f())
    println(a.f() + b.f() + c.f() + d.f() + e.f())
}
