// b108b_a06: 方案 A — 40 个同接口 class 实现者（type-id 128..167）+ 带载荷枚举，
// Array<I> 顺序派发求和；大量候选下的 subtype/is 判型链。
interface I {
    func f(): Int64
}

class K1 <: I {
    K1(let v: Int64) {}
    public func f(): Int64 { return v + 1 }
}
class K2 <: I {
    K2(let v: Int64) {}
    public func f(): Int64 { return v + 2 }
}
class K3 <: I {
    K3(let v: Int64) {}
    public func f(): Int64 { return v + 3 }
}
class K4 <: I {
    K4(let v: Int64) {}
    public func f(): Int64 { return v + 4 }
}
class K5 <: I {
    K5(let v: Int64) {}
    public func f(): Int64 { return v + 5 }
}
class K6 <: I {
    K6(let v: Int64) {}
    public func f(): Int64 { return v + 6 }
}
class K7 <: I {
    K7(let v: Int64) {}
    public func f(): Int64 { return v + 7 }
}
class K8 <: I {
    K8(let v: Int64) {}
    public func f(): Int64 { return v + 8 }
}
class K9 <: I {
    K9(let v: Int64) {}
    public func f(): Int64 { return v + 9 }
}
class K10 <: I {
    K10(let v: Int64) {}
    public func f(): Int64 { return v + 10 }
}
class K11 <: I {
    K11(let v: Int64) {}
    public func f(): Int64 { return v + 11 }
}
class K12 <: I {
    K12(let v: Int64) {}
    public func f(): Int64 { return v + 12 }
}
class K13 <: I {
    K13(let v: Int64) {}
    public func f(): Int64 { return v + 13 }
}
class K14 <: I {
    K14(let v: Int64) {}
    public func f(): Int64 { return v + 14 }
}
class K15 <: I {
    K15(let v: Int64) {}
    public func f(): Int64 { return v + 15 }
}
class K16 <: I {
    K16(let v: Int64) {}
    public func f(): Int64 { return v + 16 }
}
class K17 <: I {
    K17(let v: Int64) {}
    public func f(): Int64 { return v + 17 }
}
class K18 <: I {
    K18(let v: Int64) {}
    public func f(): Int64 { return v + 18 }
}
class K19 <: I {
    K19(let v: Int64) {}
    public func f(): Int64 { return v + 19 }
}
class K20 <: I {
    K20(let v: Int64) {}
    public func f(): Int64 { return v + 20 }
}
class K21 <: I {
    K21(let v: Int64) {}
    public func f(): Int64 { return v + 21 }
}
class K22 <: I {
    K22(let v: Int64) {}
    public func f(): Int64 { return v + 22 }
}
class K23 <: I {
    K23(let v: Int64) {}
    public func f(): Int64 { return v + 23 }
}
class K24 <: I {
    K24(let v: Int64) {}
    public func f(): Int64 { return v + 24 }
}
class K25 <: I {
    K25(let v: Int64) {}
    public func f(): Int64 { return v + 25 }
}
class K26 <: I {
    K26(let v: Int64) {}
    public func f(): Int64 { return v + 26 }
}
class K27 <: I {
    K27(let v: Int64) {}
    public func f(): Int64 { return v + 27 }
}
class K28 <: I {
    K28(let v: Int64) {}
    public func f(): Int64 { return v + 28 }
}
class K29 <: I {
    K29(let v: Int64) {}
    public func f(): Int64 { return v + 29 }
}
class K30 <: I {
    K30(let v: Int64) {}
    public func f(): Int64 { return v + 30 }
}
class K31 <: I {
    K31(let v: Int64) {}
    public func f(): Int64 { return v + 31 }
}
class K32 <: I {
    K32(let v: Int64) {}
    public func f(): Int64 { return v + 32 }
}
class K33 <: I {
    K33(let v: Int64) {}
    public func f(): Int64 { return v + 33 }
}
class K34 <: I {
    K34(let v: Int64) {}
    public func f(): Int64 { return v + 34 }
}
class K35 <: I {
    K35(let v: Int64) {}
    public func f(): Int64 { return v + 35 }
}
class K36 <: I {
    K36(let v: Int64) {}
    public func f(): Int64 { return v + 36 }
}
class K37 <: I {
    K37(let v: Int64) {}
    public func f(): Int64 { return v + 37 }
}
class K38 <: I {
    K38(let v: Int64) {}
    public func f(): Int64 { return v + 38 }
}
class K39 <: I {
    K39(let v: Int64) {}
    public func f(): Int64 { return v + 39 }
}
class K40 <: I {
    K40(let v: Int64) {}
    public func f(): Int64 { return v + 40 }
}

enum G <: I {
    | P(Int64)
    | Q
    public func f(): Int64 {
        match (this) {
            case P(x) => x
            case Q => 0
        }
    }
}

main() {
    let xs: Array<I> = [K1(1), K2(2), K3(3), K4(4), K5(5), K6(6), K7(7), K8(8), K9(9), K10(10), K11(11), K12(12), K13(13), K14(14), K15(15), K16(16), K17(17), K18(18), K19(19), K20(20), K21(21), K22(22), K23(23), K24(24), K25(25), K26(26), K27(27), K28(28), K29(29), K30(30), K31(31), K32(32), K33(33), K34(34), K35(35), K36(36), K37(37), K38(38), K39(39), K40(40), G.P(1000), G.Q]
    var sum: Int64 = 0
    for (x in xs) {
        sum = sum + x.f()
    }
    println(sum)
    println(xs[39] is K40)
    println(xs[39] is K1)
    println(xs[40] is G)
    println(xs[41] is G)
}
