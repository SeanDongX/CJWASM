// w236a: std.regex 的最小通用实现（注入到使用 Regex/Matcher 的程序中）。
// 语义按官方 std.regex 源码与 cjc 实测对齐；正则引擎为字节级回溯 VM。

// w237a: 与官方同名的模式编译异常（非法模式时抛出，消息与 PCRE2/cjc 一致）。
class RegexException <: Exception {
    public init() {
        super()
    }
    public init(message: String) {
        super(message)
    }
    public override func toString(): String {
        return "RegexException: " + message
    }
}

class __W236aIL {
    var b: Array<Int64>
    var n: Int64
    public init(cap: Int64) {
        var c = cap
        if (c < 8) { c = 8 }
        b = Array<Int64>(c, repeat: 0)
        n = 0
    }
    public func push(v: Int64): Unit {
        if (n >= b.size) { grow() }
        b[n] = v
        n = n + 1
    }
    func grow(): Unit {
        let nb = Array<Int64>(b.size * 2, repeat: 0)
        var i = 0
        while (i < n) { nb[i] = b[i]; i = i + 1 }
        b = nb
    }
    public func setv(i: Int64, v: Int64): Unit { b[i] = v }
    public func get(i: Int64): Int64 { return b[i] }
    public func len(): Int64 { return n }
    public func trunc(k: Int64): Unit { if (k < n) { n = k } }
    public func arr(): Array<Int64> {
        let a = Array<Int64>(n, repeat: 0)
        var i = 0
        while (i < n) { a[i] = b[i]; i = i + 1 }
        return a
    }
}

class __W236aC {
    var s: String
    var i: Int64
    var ng: Int64
    var nl: Int64
    var nm: Array<String>
    var nmi: Array<Int64>
    var nn: Int64
    var pr: __W236aIL
    var rg: __W236aIL
    public init(s: String) {
        this.s = s
        i = 0
        ng = 0
        nl = 0
        var cap = s.size + 1
        if (cap < 4) { cap = 4 }
        nm = Array<String>(cap, repeat: "")
        nmi = Array<Int64>(cap, repeat: 0)
        nn = 0
        pr = __W236aIL(64)
        rg = __W236aIL(16)
    }
    public func peek(): Int64 {
        if (i < s.size) { return Int64(s[i]) }
        return -1
    }
    public func adv(): Unit { i = i + 1 }
}

class __W236aComp {
    public var pr: Array<Int64>
    public var rg: Array<Int64>
    public var ng: Int64
    public var nl: Int64
    public var nm: Array<String>
    public var nmi: Array<Int64>
    public var nn: Int64
    public init(pr: Array<Int64>, rg: Array<Int64>, ng: Int64, nl: Int64,
                nm: Array<String>, nmi: Array<Int64>, nn: Int64) {
        this.pr = pr
        this.rg = rg
        this.ng = ng
        this.nl = nl
        this.nm = nm
        this.nmi = nmi
        this.nn = nn
    }
}

func __w236a_emit(c: __W236aC, op: Int64, x: Int64, y: Int64): Int64 {
    let p = c.pr.len() / 3
    c.pr.push(op)
    c.pr.push(x)
    c.pr.push(y)
    return p
}
func __w236a_setx(c: __W236aC, pc: Int64, v: Int64): Unit { c.pr.setv(pc * 3 + 1, v) }
func __w236a_sety(c: __W236aC, pc: Int64, v: Int64): Unit { c.pr.setv(pc * 3 + 2, v) }

func __w236a_addname(c: __W236aC, name: String, idx: Int64): Unit {
    if (c.nn < c.nm.size) {
        c.nm[c.nn] = name
        c.nmi[c.nn] = idx
        c.nn = c.nn + 1
    }
}

func __w236a_digit(b: Int64): Bool { return b >= 48 && b <= 57 }
func __w236a_hexv(b: Int64): Int64 {
    if (b >= 48 && b <= 57) { return b - 48 }
    if (b >= 97 && b <= 102) { return b - 87 }
    if (b >= 65 && b <= 70) { return b - 55 }
    return -1
}

func __w236a_rg_add(c: __W236aC, lo: Int64, hi: Int64): Unit {
    c.rg.push(lo)
    c.rg.push(hi)
}
func __w236a_rg_digit(c: __W236aC): Int64 {
    __w236a_rg_add(c, 48, 57)
    return 1
}
func __w236a_rg_word(c: __W236aC): Int64 {
    __w236a_rg_add(c, 48, 57)
    __w236a_rg_add(c, 65, 90)
    __w236a_rg_add(c, 95, 95)
    __w236a_rg_add(c, 97, 122)
    return 4
}
func __w236a_rg_space(c: __W236aC): Int64 {
    __w236a_rg_add(c, 9, 13)
    __w236a_rg_add(c, 32, 32)
    return 2
}

func __w236a_emit_utf8(c: __W236aC, code: Int64): Unit {
    if (code < 0) { return }
    if (code < 128) {
        __w236a_emit(c, 0, code, 0)
    } else if (code < 2048) {
        __w236a_emit(c, 0, 192 + code / 64, 0)
        __w236a_emit(c, 0, 128 + code % 64, 0)
    } else if (code < 65536) {
        __w236a_emit(c, 0, 224 + code / 4096, 0)
        __w236a_emit(c, 0, 128 + (code / 64) % 64, 0)
        __w236a_emit(c, 0, 128 + code % 64, 0)
    } else {
        __w236a_emit(c, 0, 240 + code / 262144, 0)
        __w236a_emit(c, 0, 128 + (code / 4096) % 64, 0)
        __w236a_emit(c, 0, 128 + (code / 64) % 64, 0)
        __w236a_emit(c, 0, 128 + code % 64, 0)
    }
}

// 扫描一个 atom 的结束位置（不编译）。
func __w236a_atom_end(s: String, start: Int64): Int64 {
    var i = start
    if (i >= s.size) { return i }
    let c = Int64(s[i])
    if (c == 92) {
        i = i + 1
        if (i >= s.size) { return i }
        let e = Int64(s[i])
        if (e == 120) {
            i = i + 1
            if (i < s.size && Int64(s[i]) == 123) {
                while (i < s.size && Int64(s[i]) != 125) { i = i + 1 }
                if (i < s.size) { i = i + 1 }
            } else {
                var k = 0
                while (k < 2 && i < s.size) { i = i + 1; k = k + 1 }
            }
        } else if (e == 117) {
            i = i + 1
            if (i < s.size && Int64(s[i]) == 123) {
                while (i < s.size && Int64(s[i]) != 125) { i = i + 1 }
                if (i < s.size) { i = i + 1 }
            } else {
                var k = 0
                while (k < 4 && i < s.size) { i = i + 1; k = k + 1 }
            }
        } else if (e >= 49 && e <= 57) {
            i = i + 1
            var num = e - 48
            if (i < s.size && Int64(s[i]) >= 48 && Int64(s[i]) <= 57
                && num * 10 + (Int64(s[i]) - 48) <= 99) {
                i = i + 1
            }
        } else {
            i = i + 1
        }
        return i
    }
    if (c == 40) {
        var depth = 1
        i = i + 1
        while (i < s.size && depth > 0) {
            let d = Int64(s[i])
            if (d == 92) { i = i + 2 }
            else if (d == 40) { depth = depth + 1; i = i + 1 }
            else if (d == 41) { depth = depth - 1; i = i + 1 }
            else { i = i + 1 }
        }
        return i
    }
    if (c == 91) {
        i = i + 1
        if (i < s.size && Int64(s[i]) == 94) { i = i + 1 }
        if (i < s.size && Int64(s[i]) == 93) { i = i + 1 }
        while (i < s.size) {
            let d = Int64(s[i])
            if (d == 92) { i = i + 2 }
            else if (d == 91 && i + 1 < s.size && Int64(s[i + 1]) == 58) {
                // POSIX 类 [:name:]：跳过其内部 ']'
                var j = i + 2
                var term = -1
                while (j + 1 < s.size) {
                    if (Int64(s[j]) == 58 && Int64(s[j + 1]) == 93) { term = j; break }
                    j = j + 1
                }
                if (term >= 0) { i = term + 2 } else { i = i + 2 }
            }
            else if (d == 93) { i = i + 1; return i }
            else { i = i + 1 }
        }
        return i
    }
    return i + 1
}

// 统计 [a,b) 内捕获组个数（近似，匹配编译口径）。
func __w236a_count_groups(s: String, a: Int64, b: Int64): Int64 {
    var i = a
    var cnt = 0
    while (i < b) {
        let ch = Int64(s[i])
        if (ch == 92) {
            i = i + 2
        } else if (ch == 40) {
            // (?(cond)... 条件组：跳过条件部分，不计组
            if (i + 1 < b && Int64(s[i + 1]) == 63 && i + 2 < b && Int64(s[i + 2]) == 40) {
                var j = i + 3
                var dd = 1
                while (j < b && dd > 0) {
                    let d2 = Int64(s[j])
                    if (d2 == 92) { j = j + 2 }
                    else if (d2 == 40) { dd = dd + 1; j = j + 1 }
                    else if (d2 == 41) { dd = dd - 1; j = j + 1 }
                    else { j = j + 1 }
                }
                i = j
            } else {
            var cap = true
            if (i + 1 < b && Int64(s[i + 1]) == 63) {
                cap = false
                if (i + 2 < b && Int64(s[i + 2]) == 60) {
                    if (i + 3 < b && Int64(s[i + 3]) == 61) { cap = false }
                    else if (i + 3 < b && Int64(s[i + 3]) == 33) { cap = false }
                    else { cap = true }
                } else if (i + 2 < b && Int64(s[i + 2]) == 80) {
                    cap = true
                }
            }
            if (cap) { cnt = cnt + 1 }
            i = i + 1
            }
        } else {
            i = i + 1
        }
    }
    return cnt
}

// 解析类内字符/转义，返回码值并前移。
func __w236a_class_char(c: __W236aC): Int64 {
    let e = c.peek()
    if (e < 0) { return 0 }
    c.adv()
    if (e != 92) { return e }
    let f = c.peek()
    if (f < 0) { return 92 }
    c.adv()
    if (f == 110) { return 10 }
    if (f == 114) { return 13 }
    if (f == 116) { return 9 }
    if (f == 102) { return 12 }
    if (f == 118) { return 11 }
    if (f == 97) { return 7 }
    if (f == 101) { return 27 }
    if (f == 120) {
        if (c.peek() == 123) {
            c.adv()
            var code = 0
            while (c.peek() >= 0 && c.peek() != 125) {
                let h = __w236a_hexv(c.peek())
                if (h >= 0) { code = code * 16 + h }
                c.adv()
            }
            if (c.peek() == 125) { c.adv() }
            return code
        }
        var code = 0
        var k = 0
        while (k < 2 && __w236a_hexv(c.peek()) >= 0) {
            code = code * 16 + __w236a_hexv(c.peek())
            c.adv()
            k = k + 1
        }
        return code
    }
    if (f == 117) {
        if (c.peek() == 123) {
            c.adv()
            var code = 0
            while (c.peek() >= 0 && c.peek() != 125) {
                let h = __w236a_hexv(c.peek())
                if (h >= 0) { code = code * 16 + h }
                c.adv()
            }
            if (c.peek() == 125) { c.adv() }
            return code
        }
        var code = 0
        var k = 0
        while (k < 4 && __w236a_hexv(c.peek()) >= 0) {
            code = code * 16 + __w236a_hexv(c.peek())
            c.adv()
            k = k + 1
        }
        return code
    }
    return f
}

// POSIX 字符类 [:name:]/[:^name:] 的 ASCII 口径区间（PCRE2 默认 UCP 关闭）。
func __w236a_posix_ranges(c: __W236aC, nm: String, neg: Bool): Int64 {
    let m = Array<Bool>(256, repeat: false)
    var k = 0
    while (k < 256) {
        let b = k
        var on = false
        if (nm == "alnum") { on = (b >= 48 && b <= 57) || (b >= 65 && b <= 90) || (b >= 97 && b <= 122) }
        else if (nm == "alpha") { on = (b >= 65 && b <= 90) || (b >= 97 && b <= 122) }
        else if (nm == "ascii") { on = b <= 127 }
        else if (nm == "blank") { on = b == 9 || b == 32 }
        else if (nm == "cntrl") { on = b <= 31 || b == 127 }
        else if (nm == "digit") { on = b >= 48 && b <= 57 }
        else if (nm == "graph") { on = b >= 33 && b <= 126 }
        else if (nm == "lower") { on = b >= 97 && b <= 122 }
        else if (nm == "print") { on = b >= 32 && b <= 126 }
        else if (nm == "punct") {
            on = (b >= 33 && b <= 47) || (b >= 58 && b <= 64) || (b >= 91 && b <= 96) || (b >= 123 && b <= 126)
        }
        else if (nm == "space") { on = (b >= 9 && b <= 13) || b == 32 }
        else if (nm == "upper") { on = b >= 65 && b <= 90 }
        else if (nm == "word") {
            on = (b >= 48 && b <= 57) || (b >= 65 && b <= 90) || b == 95 || (b >= 97 && b <= 122)
        }
        else if (nm == "xdigit") {
            on = (b >= 48 && b <= 57) || (b >= 65 && b <= 70) || (b >= 97 && b <= 102)
        }
        if (neg) { on = !on }
        m[k] = on
        k = k + 1
    }
    var count = 0
    k = 0
    while (k < 256) {
        if (m[k]) {
            let lo = k
            while (k < 256 && m[k]) { k = k + 1 }
            __w236a_rg_add(c, lo, k - 1)
            count = count + 1
        } else {
            k = k + 1
        }
    }
    return count
}

// 解析字符类 [...]；neg 对应 [^...]。
func __w236a_class(c: __W236aC, neg: Bool): Unit {
    c.adv()
    var isNeg = neg
    if (c.peek() == 94) { isNeg = true; c.adv() }
    let start = c.rg.len()
    var count = 0
    var first = true
    while (c.i < c.s.size) {
        let ch = c.peek()
        if (ch == 93 && !first) { c.adv(); break }
        first = false
        if (ch == 91 && c.i + 1 < c.s.size && Int64(c.s[c.i + 1]) == 58) {
            var j = c.i + 2
            var term = -1
            while (j + 1 < c.s.size) {
                if (Int64(c.s[j]) == 58 && Int64(c.s[j + 1]) == 93) { term = j; break }
                j = j + 1
            }
            if (term >= 0) {
                var ns = c.i + 2
                var neg2 = false
                if (ns < term && Int64(c.s[ns]) == 94) { neg2 = true; ns = ns + 1 }
                let nm = c.s[ns..term]
                c.i = term + 2
                if (__w236a_vposix(nm)) {
                    count = count + __w236a_posix_ranges(c, nm, neg2)
                }
                continue
            }
        }
        if (ch == 92) {
            c.adv()
            let e = c.peek()
            if (e == 100) {
                c.adv()
                __w236a_rg_add(c, 48, 57)
                count = count + 1
            } else if (e == 119) {
                c.adv()
                count = count + __w236a_rg_word(c)
            } else if (e == 115) {
                c.adv()
                count = count + __w236a_rg_space(c)
            } else if (e == 68) {
                c.adv()
                __w236a_rg_add(c, 0, 47)
                __w236a_rg_add(c, 58, 255)
                count = count + 2
            } else if (e == 87) {
                c.adv()
                __w236a_rg_add(c, 0, 47)
                __w236a_rg_add(c, 58, 64)
                __w236a_rg_add(c, 91, 94)
                __w236a_rg_add(c, 96, 96)
                __w236a_rg_add(c, 123, 255)
                count = count + 5
            } else if (e == 83) {
                c.adv()
                __w236a_rg_add(c, 0, 8)
                __w236a_rg_add(c, 14, 31)
                __w236a_rg_add(c, 33, 255)
                count = count + 3
            } else {
                let lo = __w236a_class_char(c)
                if (c.peek() == 45 && c.i + 1 < c.s.size && Int64(c.s[c.i + 1]) != 93) {
                    c.adv()
                    let hi = __w236a_class_char(c)
                    if (hi >= lo) { __w236a_rg_add(c, lo, hi) } else { __w236a_rg_add(c, hi, lo) }
                } else {
                    __w236a_rg_add(c, lo, lo)
                }
                count = count + 1
            }
        } else {
            c.adv()
            if (c.peek() == 45 && c.i + 1 < c.s.size && Int64(c.s[c.i + 1]) != 93) {
                c.adv()
                let hi = __w236a_class_char(c)
                if (hi >= ch) { __w236a_rg_add(c, ch, hi) } else { __w236a_rg_add(c, hi, ch) }
            } else {
                __w236a_rg_add(c, ch, ch)
            }
            count = count + 1
        }
    }
    if (isNeg) {
        __w236a_emit(c, 16, start, count)
    } else {
        __w236a_emit(c, 2, start, count)
    }
}

// 解析 [n,m] 量词；返回结束位置（不匹配则 -> 返回 -1）。
func __w236a_brace(c: __W236aC, q: Int64, nOut: Array<Int64>): Int64 {
    var j = q + 1
    var n: Int64 = 0
    var hasN = false
    while (j < c.s.size && __w236a_digit(Int64(c.s[j]))) {
        if (n < 100000) { n = n * 10 + (Int64(c.s[j]) - 48) }
        j = j + 1
        hasN = true
    }
    if (!hasN) { return -1 }
    var hasComma = false
    var m: Int64 = n
    var hasM = false
    if (j < c.s.size && Int64(c.s[j]) == 44) {
        hasComma = true
        j = j + 1
        m = 0
        while (j < c.s.size && __w236a_digit(Int64(c.s[j]))) {
            if (m < 100000) { m = m * 10 + (Int64(c.s[j]) - 48) }
            j = j + 1
            hasM = true
        }
    }
    if (j < c.s.size && Int64(c.s[j]) == 125) {
        j = j + 1
        if (n > 1000) { n = 1000 }
        if (hasM) {
            if (m > 1000) { m = 1000 }
            if (m < n) { m = n }
        }
        nOut[0] = n
        nOut[1] = m
        nOut[2] = 0
        if (hasComma && !hasM) { nOut[2] = 1 }
        if (hasComma && hasM) { nOut[2] = 2 }
        return j
    }
    return -1
}

func __w236a_atom(c: __W236aC): Unit {
    let ch = c.peek()
    if (ch < 0) { return }
    if (ch == 40) {
        c.adv()
        let n = c.peek()
        if (n == 63) {
            c.adv()
            let m = c.peek()
            if (m == 58) {
                c.adv()
                __w236a_alt(c)
                if (c.peek() == 41) { c.adv() }
                return
            }
            if (m == 61) {
                c.adv()
                let lh = __w236a_emit(c, 14, 0, 0)
                let sub = c.pr.len() / 3
                __w236a_alt(c)
                if (c.peek() == 41) { c.adv() }
                __w236a_emit(c, 6, 0, 0)
                let aft = c.pr.len() / 3
                __w236a_setx(c, lh, sub)
                __w236a_sety(c, lh, aft)
                return
            }
            if (m == 33) {
                c.adv()
                let lh = __w236a_emit(c, 15, 0, 0)
                let sub = c.pr.len() / 3
                __w236a_alt(c)
                if (c.peek() == 41) { c.adv() }
                __w236a_emit(c, 6, 0, 0)
                let aft = c.pr.len() / 3
                __w236a_setx(c, lh, sub)
                __w236a_sety(c, lh, aft)
                return
            }
            if (m == 60) {
                c.adv()
                let k = c.peek()
                if (k == 61 || k == 33) {
                    // (?<=...) / (?<!...) 定长/有限长后视：从 pos 向前试起点
                    c.adv()
                    let op = if (k == 61) { 18 } else { 20 }
                    let lh = __w236a_emit(c, op, 0, 0)
                    let sub = c.pr.len() / 3
                    __w236a_emit(c, 19, 4096, 0)
                    __w236a_emit(c, 5, 0, 0)
                    __w236a_alt(c)
                    if (c.peek() == 41) { c.adv() }
                    __w236a_emit(c, 5, 1, 0)
                    __w236a_emit(c, 6, 0, 0)
                    let aft = c.pr.len() / 3
                    __w236a_setx(c, lh, sub)
                    __w236a_sety(c, lh, aft)
                    return
                }
                // (?<name>...) 命名捕获
                let nstart = c.i
                while (c.peek() >= 0 && c.peek() != 62) { c.adv() }
                let nend = c.i
                if (c.peek() == 62) { c.adv() }
                c.ng = c.ng + 1
                __w236a_addname(c, c.s[nstart..nend], c.ng)
                let g = c.ng
                __w236a_emit(c, 5, 2 * g, 0)
                __w236a_alt(c)
                if (c.peek() == 41) { c.adv() }
                __w236a_emit(c, 5, 2 * g + 1, 0)
                return
            }
            if (m == 80) {
                c.adv()
                if (c.peek() == 60) { c.adv() }
                let nstart = c.i
                while (c.peek() >= 0 && c.peek() != 62) { c.adv() }
                let nend = c.i
                if (c.peek() == 62) { c.adv() }
                c.ng = c.ng + 1
                __w236a_addname(c, c.s[nstart..nend], c.ng)
                let g = c.ng
                __w236a_emit(c, 5, 2 * g, 0)
                __w236a_alt(c)
                if (c.peek() == 41) { c.adv() }
                __w236a_emit(c, 5, 2 * g + 1, 0)
                return
            }
            // 未知 (?...) → 非捕获组
            __w236a_alt(c)
            if (c.peek() == 41) { c.adv() }
            return
        }
        c.ng = c.ng + 1
        let g = c.ng
        __w236a_emit(c, 5, 2 * g, 0)
        __w236a_alt(c)
        if (c.peek() == 41) { c.adv() }
        __w236a_emit(c, 5, 2 * g + 1, 0)
        return
    }
    if (ch == 91) { __w236a_class(c, false); return }
    if (ch == 46) { c.adv(); __w236a_emit(c, 1, 0, 0); return }
    if (ch == 94) { c.adv(); __w236a_emit(c, 7, 0, 0); return }
    if (ch == 36) { c.adv(); __w236a_emit(c, 8, 0, 0); return }
    if (ch == 92) { __w236a_escape(c); return }
    c.adv()
    __w236a_emit(c, 0, ch, 0)
}

func __w236a_escape(c: __W236aC): Unit {
    c.adv()
    let e = c.peek()
    if (e < 0) { return }
    c.adv()
    if (e == 110) { __w236a_emit(c, 0, 10, 0); return }
    if (e == 114) { __w236a_emit(c, 0, 13, 0); return }
    if (e == 116) { __w236a_emit(c, 0, 9, 0); return }
    if (e == 102) { __w236a_emit(c, 0, 12, 0); return }
    if (e == 118) { __w236a_emit(c, 0, 11, 0); return }
    if (e == 97) { __w236a_emit(c, 0, 7, 0); return }
    if (e == 101) { __w236a_emit(c, 0, 27, 0); return }
    if (e == 48) {
        var code = 0
        var k = 0
        while (k < 3 && c.peek() >= 48 && c.peek() <= 55 && code < 32) {
            code = code * 8 + (c.peek() - 48)
            c.adv()
            k = k + 1
        }
        __w236a_emit(c, 0, code, 0)
        return
    }
    if (e >= 49 && e <= 57) {
        var num = e - 48
        if (c.peek() >= 48 && c.peek() <= 57 && num * 10 + (c.peek() - 48) <= 99) {
            num = num * 10 + (c.peek() - 48)
            c.adv()
        }
        if (num <= c.ng) {
            __w236a_emit(c, 9, num, 0)
        } else {
            __w236a_emit(c, 17, 0, 0)
        }
        return
    }
    if (e == 100) {
        let st = c.rg.len()
        __w236a_rg_add(c, 48, 57)
        __w236a_emit(c, 2, st, 1)
        return
    }
    if (e == 68) {
        let st = c.rg.len()
        __w236a_rg_add(c, 48, 57)
        __w236a_emit(c, 16, st, 1)
        return
    }
    if (e == 119) {
        let st = c.rg.len()
        __w236a_rg_word(c)
        __w236a_emit(c, 2, st, 4)
        return
    }
    if (e == 87) {
        let st = c.rg.len()
        __w236a_rg_word(c)
        __w236a_emit(c, 16, st, 4)
        return
    }
    if (e == 115) {
        let st = c.rg.len()
        __w236a_rg_space(c)
        __w236a_emit(c, 2, st, 2)
        return
    }
    if (e == 83) {
        let st = c.rg.len()
        __w236a_rg_space(c)
        __w236a_emit(c, 16, st, 2)
        return
    }
    if (e == 98) { __w236a_emit(c, 10, 0, 0); return }
    if (e == 66) { __w236a_emit(c, 11, 0, 0); return }
    if (e == 65) { __w236a_emit(c, 12, 0, 0); return }
    if (e == 122) { __w236a_emit(c, 13, 0, 0); return }
    if (e == 90) { __w236a_emit(c, 8, 0, 0); return }
    if (e == 120) {
        if (c.peek() == 123) {
            c.adv()
            var code = 0
            while (c.peek() >= 0 && c.peek() != 125) {
                let h = __w236a_hexv(c.peek())
                if (h >= 0) { code = code * 16 + h }
                c.adv()
            }
            if (c.peek() == 125) { c.adv() }
            __w236a_emit_utf8(c, code)
            return
        }
        var code = 0
        var k = 0
        while (k < 2 && __w236a_hexv(c.peek()) >= 0) {
            code = code * 16 + __w236a_hexv(c.peek())
            c.adv()
            k = k + 1
        }
        __w236a_emit_utf8(c, code)
        return
    }
    if (e == 117) {
        if (c.peek() == 123) {
            c.adv()
            var code = 0
            while (c.peek() >= 0 && c.peek() != 125) {
                let h = __w236a_hexv(c.peek())
                if (h >= 0) { code = code * 16 + h }
                c.adv()
            }
            if (c.peek() == 125) { c.adv() }
            __w236a_emit_utf8(c, code)
            return
        }
        var code = 0
        var k = 0
        while (k < 4 && __w236a_hexv(c.peek()) >= 0) {
            code = code * 16 + __w236a_hexv(c.peek())
            c.adv()
            k = k + 1
        }
        __w236a_emit_utf8(c, code)
        return
    }
    __w236a_emit(c, 0, e, 0)
}

func __w236a_repeat(c: __W236aC): Unit {
    let atomStart = c.i
    let atomEnd = __w236a_atom_end(c.s, atomStart)
    var op: Int64 = 0
    if (atomEnd < c.s.size) { op = Int64(c.s[atomEnd]) }
    if (op == 42 || op == 43 || op == 63) {
        var lazy = false
        var qend = atomEnd + 1
        if (qend < c.s.size && Int64(c.s[qend]) == 63) { lazy = true; qend = qend + 1 }
        let grp = c.ng
        let delta = __w236a_count_groups(c.s, atomStart, atomEnd)
        if (op == 42) {
            let lid = c.nl
            c.nl = c.nl + 1
            let sp = __w236a_emit(c, 3, 0, 0)
            let body = __w236a_emit(c, 22, lid, 0)
            c.i = atomStart
            c.ng = grp
            __w236a_atom(c)
            __w236a_emit(c, 23, sp, lid)
            let out = c.pr.len() / 3
            if (lazy) { __w236a_setx(c, sp, out); __w236a_sety(c, sp, body) }
            else { __w236a_setx(c, sp, body); __w236a_sety(c, sp, out) }
        } else if (op == 43) {
            // w237a: + 编译为「一次必选 + 星号循环」，使空迭代保护可达
            let lid = c.nl
            c.nl = c.nl + 1
            c.i = atomStart
            c.ng = grp
            __w236a_atom(c)
            let sp = __w236a_emit(c, 3, 0, 0)
            let body = __w236a_emit(c, 22, lid, 0)
            c.i = atomStart
            c.ng = grp
            __w236a_atom(c)
            __w236a_emit(c, 23, sp, lid)
            let out = c.pr.len() / 3
            if (lazy) { __w236a_setx(c, sp, out); __w236a_sety(c, sp, body) }
            else { __w236a_setx(c, sp, body); __w236a_sety(c, sp, out) }
        } else {
            let sp = __w236a_emit(c, 3, 0, 0)
            let body = c.pr.len() / 3
            c.i = atomStart
            c.ng = grp
            __w236a_atom(c)
            let out = c.pr.len() / 3
            if (lazy) { __w236a_setx(c, sp, out); __w236a_sety(c, sp, body) }
            else { __w236a_setx(c, sp, body); __w236a_sety(c, sp, out) }
        }
        c.ng = grp + delta
        c.i = qend
        return
    }
    if (op == 123) {
        let q = Array<Int64>(3, repeat: 0)
        let j = __w236a_brace(c, atomEnd, q)
        if (j >= 0) {
            let n = q[0]
            let m = q[1]
            let kind = q[2]
            let grp = c.ng
            let delta = __w236a_count_groups(c.s, atomStart, atomEnd)
            var k = 0
            while (k < n) {
                c.i = atomStart
                c.ng = grp
                __w236a_atom(c)
                k = k + 1
            }
            if (kind == 1) {
                let lid = c.nl
                c.nl = c.nl + 1
                let sp = __w236a_emit(c, 3, 0, 0)
                let body = __w236a_emit(c, 22, lid, 0)
                c.i = atomStart
                c.ng = grp
                __w236a_atom(c)
                __w236a_emit(c, 23, sp, lid)
                let out = c.pr.len() / 3
                __w236a_setx(c, sp, body)
                __w236a_sety(c, sp, out)
            } else if (kind == 2) {
                var extra = m - n
                var k2 = 0
                while (k2 < extra) {
                    let sp = __w236a_emit(c, 3, 0, 0)
                    let body = c.pr.len() / 3
                    c.i = atomStart
                    c.ng = grp
                    __w236a_atom(c)
                    let out = c.pr.len() / 3
                    __w236a_setx(c, sp, body)
                    __w236a_sety(c, sp, out)
                    k2 = k2 + 1
                }
            }
            c.ng = grp + delta
            c.i = j
            return
        }
    }
    c.i = atomStart
    __w236a_atom(c)
    c.i = atomEnd
}

func __w236a_concat(c: __W236aC): Unit {
    while (c.i < c.s.size) {
        let ch = c.peek()
        if (ch == 41 || ch == 124) { break }
        __w236a_repeat(c)
    }
}

func __w236a_scan_alt(s: String, from: Int64): Bool {
    var i = from
    var depth = 0
    while (i < s.size) {
        let ch = Int64(s[i])
        if (ch == 92) {
            i = i + 2
        } else if (ch == 91) {
            i = i + 1
            if (i < s.size && Int64(s[i]) == 94) { i = i + 1 }
            if (i < s.size && Int64(s[i]) == 93) { i = i + 1 }
            while (i < s.size && Int64(s[i]) != 93) {
                if (Int64(s[i]) == 92) { i = i + 2 }
                else if (Int64(s[i]) == 91 && i + 1 < s.size && Int64(s[i + 1]) == 58) {
                    var j = i + 2
                    var term = -1
                    while (j + 1 < s.size) {
                        if (Int64(s[j]) == 58 && Int64(s[j + 1]) == 93) { term = j; break }
                        j = j + 1
                    }
                    if (term >= 0) { i = term + 2 } else { i = i + 2 }
                }
                else { i = i + 1 }
            }
            if (i < s.size) { i = i + 1 }
        } else if (ch == 40) {
            depth = depth + 1
            i = i + 1
        } else if (ch == 41) {
            if (depth == 0) { return false }
            depth = depth - 1
            i = i + 1
        } else if (ch == 124) {
            if (depth == 0) { return true }
            i = i + 1
        } else {
            i = i + 1
        }
    }
    return false
}

func __w236a_alt(c: __W236aC): Unit {
    if (!__w236a_scan_alt(c.s, c.i)) {
        __w236a_concat(c)
        return
    }
    let sp = __w236a_emit(c, 3, 0, 0)
    __w236a_setx(c, sp, c.pr.len() / 3)
    __w236a_concat(c)
    if (c.peek() == 124) {
        c.adv()
        let j = __w236a_emit(c, 4, 0, 0)
        __w236a_sety(c, sp, c.pr.len() / 3)
        __w236a_alt(c)
        __w236a_setx(c, j, c.pr.len() / 3)
    } else {
        __w236a_sety(c, sp, c.pr.len() / 3)
    }
}

// ===== w237a: 非法模式校验（消息与偏移按 PCRE2/cjc 实测） =====
func __w236a_isalpha(b: Int64): Bool {
    if (b >= 65 && b <= 90) { return true }
    if (b >= 97 && b <= 122) { return true }
    return false
}
func __w236a_isdigit(b: Int64): Bool { return b >= 48 && b <= 57 }
func __w236a_isnamch(b: Int64): Bool {
    if (__w236a_isalpha(b) || __w236a_isdigit(b) || b == 95) { return true }
    return false
}
func __w236a_verr(pat: String, off: Int64, msg: String): Unit {
    throw RegexException(
        "Compilation for pattern `" + pat + "` failed at offset " + off.toString() + ": " + msg + ".")
}
func __w236a_sub(s: String, a: Int64, b: Int64): String {
    if (b <= a) { return "" }
    return s[a..b]
}
func __w236a_vposix(nm: String): Bool {
    if (nm == "alnum") { return true }
    if (nm == "alpha") { return true }
    if (nm == "ascii") { return true }
    if (nm == "blank") { return true }
    if (nm == "cntrl") { return true }
    if (nm == "digit") { return true }
    if (nm == "graph") { return true }
    if (nm == "lower") { return true }
    if (nm == "print") { return true }
    if (nm == "punct") { return true }
    if (nm == "space") { return true }
    if (nm == "upper") { return true }
    if (nm == "word") { return true }
    if (nm == "xdigit") { return true }
    return false
}
func __w236a_vprop(nm: String): Bool {
    if (nm.size == 0) { return false }
    if (nm == "Any" || nm == "L&") { return true }
    let f = Int64(nm[0])
    let isCat = f == 76 || f == 77 || f == 78 || f == 80 || f == 83 || f == 90 || f == 67
    if (nm.size == 1) { return isCat }
    if (nm.size == 2) {
        if (isCat && Int64(nm[1]) >= 97 && Int64(nm[1]) <= 122) { return true }
        return false
    }
    // 常见 Unicode 脚本名（长名只接受白名单，避免误放行 \p{Bogus}）
    if (nm == "Greek" || nm == "Latin" || nm == "Han" || nm == "Cyrillic") { return true }
    if (nm == "Arabic" || nm == "Hebrew" || nm == "Hiragana" || nm == "Katakana") { return true }
    if (nm == "Thai" || nm == "Devanagari" || nm == "Hangul" || nm == "Common") { return true }
    if (nm == "Inherited" || nm == "Bengali" || nm == "Tamil" || nm == "Telugu") { return true }
    if (nm == "Kannada" || nm == "Malayalam" || nm == "Gujarati" || nm == "Gurmukhi") { return true }
    if (nm == "Oriya" || nm == "Sinhala" || nm == "Myanmar" || nm == "Khmer") { return true }
    if (nm == "Lao" || nm == "Tibetan" || nm == "Georgian" || nm == "Armenian") { return true }
    if (nm == "Ethiopic" || nm == "Cherokee" || nm == "Mongolian" || nm == "Syriac") { return true }
    if (nm == "Thaana" || nm == "Xan" || nm == "Xps" || nm == "Xsp") { return true }
    if (nm == "Xuc" || nm == "Xwd" || nm == "Old_Italic" || nm == "Gothic") { return true }
    if (nm == "Runic" || nm == "Coptic" || nm == "Yi" || nm == "Bopomofo") { return true }
    if (nm == "Braille" || nm == "Deseret" || nm == "Ogham" || nm == "Tagalog") { return true }
    if (nm == "Tagbanwa" || nm == "Limbu" || nm == "Buginese") { return true }
    return false
}
func __w236a_vverb(nm: String): Bool {
    if (nm == "UTF" || nm == "UCP" || nm == "F" || nm == "CR" || nm == "LF") { return true }
    if (nm == "CRLF" || nm == "ANYCRLF" || nm == "ANY" || nm == "BSR_ANYCRLF") { return true }
    if (nm == "BSR_UNICODE" || nm == "NO_AUTO_POSSESS" || nm == "NO_START_OPT") { return true }
    if (nm == "NO_JIT" || nm == "NOTEMPTY" || nm == "NOTEMPTY_ATSTART") { return true }
    if (nm == "NO_AUTO_CALLOUT" || nm == "AUTO_CALLOUT") { return true }
    // 形如 LIMIT_MATCH=n / LIMIT_RECURSION=n / MAX_VARLOOKBEHIND=n 的带参 verb
    if (nm.size > 12) {
        if (nm[0..12] == "LIMIT_MATCH=") { return true }
    }
    if (nm.size > 16) {
        if (nm[0..16] == "LIMIT_RECURSION=") { return true }
    }
    return false
}

func __w236a_vchkname(pat: String, a: Int64, b: Int64, names: Array<String>, nnames: Int64): Unit {
    var k = 0
    while (k < nnames) {
        if (names[k] == __w236a_sub(pat, a, b)) { return }
        k = k + 1
    }
    __w236a_verr(pat, a, "reference to non-existent subpattern")
}

// 校验并跳过类内一个转义；返回新的扫描位置。incls=true 表示在字符类内。
func __w236a_vesc(pat: String, i: Int64, groups: Int64, incls: Bool,
                  names: Array<String>, nnames: Int64): Int64 {
    let n = pat.size
    if (i + 1 >= n) { __w236a_verr(pat, n, "\\ at end of pattern") }
    let e = Int64(pat[i + 1])
    let p2 = i + 2
    // 字母转义分类
    let unsup = e == 108 || e == 76 || e == 117 || e == 85 || e == 70
    if (unsup) {
        __w236a_verr(pat, p2, "PCRE2 does not support \\F, \\L, \\l, \\N{name}, \\U, or \\u")
    }
    if (e == 99) {
        if (p2 >= n) { __w236a_verr(pat, n, "\\c at end of pattern") }
        return p2 + 1
    }
    if (e == 120) {
        if (p2 < n && Int64(pat[p2]) == 123) {
            var j = p2 + 1
            var has = false
            var val: Int64 = 0
            while (j < n && Int64(pat[j]) != 125) {
                let h = __w236a_hexv(Int64(pat[j]))
                if (h < 0) { __w236a_verr(pat, j, "non-hex character in \\x{} (closing brace missing?)") }
                val = val * 16 + h
                has = true
                j = j + 1
            }
            if (j >= n) { __w236a_verr(pat, n, "digits missing in \\x{} or \\o{} or \\N{U+}") }
            if (!has) { __w236a_verr(pat, j, "digits missing in \\x{} or \\o{} or \\N{U+}") }
            if (val > 1114111) { __w236a_verr(pat, j, "character code point value in \\x{} or \\o{} is too large") }
            return j + 1
        }
        var j = p2
        var k = 0
        while (k < 2 && j < n && __w236a_hexv(Int64(pat[j])) >= 0) { j = j + 1; k = k + 1 }
        return j
    }
    if (e == 111) {
        if (p2 >= n || Int64(pat[p2]) != 123) { __w236a_verr(pat, i + 1, "missing opening brace after \\o") }
        var j = p2 + 1
        var has = false
        var val: Int64 = 0
        while (j < n && Int64(pat[j]) != 125) {
            let d = Int64(pat[j])
            if (d < 48 || d > 55) { __w236a_verr(pat, j, "non-octal character in \\o{} (closing brace missing?)") }
            val = val * 8 + (d - 48)
            has = true
            j = j + 1
        }
        if (j >= n) { __w236a_verr(pat, n, "digits missing in \\x{} or \\o{} or \\N{U+}") }
        if (!has) { __w236a_verr(pat, j, "digits missing in \\x{} or \\o{} or \\N{U+}") }
        if (val > 1114111) { __w236a_verr(pat, j, "character code point value in \\x{} or \\o{} is too large") }
        return j + 1
    }
    if (e == 112 || e == 80) {
        if (p2 < n && Int64(pat[p2]) == 123) {
            var j = p2 + 1
            while (j < n && Int64(pat[j]) != 125) { j = j + 1 }
            if (j >= n) { __w236a_verr(pat, n, "malformed \\P or \\p sequence") }
            var ok = false
            if (j > p2 + 1) { ok = __w236a_vprop(__w236a_sub(pat, p2 + 1, j)) }
            if (!ok) { __w236a_verr(pat, j + 1, "unknown property after \\P or \\p") }
            return j + 1
        }
        if (p2 < n && __w236a_isalpha(Int64(pat[p2]))) { return p2 + 1 }
        __w236a_verr(pat, n, "malformed \\P or \\p sequence")
        return n
    }
    if (e == 103) {
        if (p2 < n) {
            let t = Int64(pat[p2])
            if (t == 123) {
                var j = p2 + 1
                var num: Int64 = 0
                var hasd = false
                while (j < n && __w236a_isdigit(Int64(pat[j]))) {
                    num = num * 10 + (Int64(pat[j]) - 48)
                    hasd = true
                    j = j + 1
                }
                if (hasd) {
                    if (j < n && Int64(pat[j]) == 125) {
                        if (num > groups) { __w236a_verr(pat, j, "reference to non-existent subpattern") }
                        return j + 1
                    }
                }
                while (j < n && Int64(pat[j]) != 125) { j = j + 1 }
                if (j >= n) { __w236a_verr(pat, n, "malformed \\P or \\p sequence") }
                return j + 1
            }
            if (t == 60) {
                var j = p2 + 1
                while (j < n && Int64(pat[j]) != 62) { j = j + 1 }
                if (j >= n) { __w236a_verr(pat, n, "malformed \\P or \\p sequence") }
                return j + 1
            }
            if (t == 39) {
                var j = p2 + 1
                while (j < n && Int64(pat[j]) != 39) { j = j + 1 }
                if (j >= n) { __w236a_verr(pat, n, "malformed \\P or \\p sequence") }
                return j + 1
            }
            if (__w236a_isdigit(t)) {
                var j = p2
                var num: Int64 = 0
                while (j < n && __w236a_isdigit(Int64(pat[j]))) {
                    num = num * 10 + (Int64(pat[j]) - 48)
                    j = j + 1
                }
                if (num > groups) { __w236a_verr(pat, j, "reference to non-existent subpattern") }
                return j
            }
        }
        __w236a_verr(pat, n, "\\g is not followed by a braced, angle-bracketed, or quoted name/number or by a plain number")
        return n
    }
    if (e == 107) {
        if (p2 < n) {
            let t = Int64(pat[p2])
            if (t == 60) {
                var j = p2 + 1
                while (j < n && Int64(pat[j]) != 62) { j = j + 1 }
                if (j >= n) { __w236a_verr(pat, n, "malformed \\P or \\p sequence") }
                __w236a_vchkname(pat, p2 + 1, j, names, nnames)
                return j + 1
            }
            if (t == 123) {
                var j = p2 + 1
                while (j < n && Int64(pat[j]) != 125) { j = j + 1 }
                if (j >= n) { __w236a_verr(pat, n, "malformed \\P or \\p sequence") }
                var alldig = true
                var kk = p2 + 1
                if (kk >= j) { alldig = false }
                while (kk < j) {
                    if (!__w236a_isdigit(Int64(pat[kk]))) { alldig = false }
                    kk = kk + 1
                }
                if (!alldig) { __w236a_vchkname(pat, p2 + 1, j, names, nnames) }
                return j + 1
            }
            if (t == 39) {
                var j = p2 + 1
                while (j < n && Int64(pat[j]) != 39) { j = j + 1 }
                if (j >= n) { __w236a_verr(pat, n, "malformed \\P or \\p sequence") }
                __w236a_vchkname(pat, p2 + 1, j, names, nnames)
                return j + 1
            }
        }
        __w236a_verr(pat, n, "\\k is not followed by a braced, angle-bracketed, or quoted name")
        return n
    }
    if (e == 78) {
        if (p2 < n && Int64(pat[p2]) == 123) {
            __w236a_verr(pat, p2, "PCRE2 does not support \\F, \\L, \\l, \\N{name}, \\U, or \\u")
        }
        if (incls) { __w236a_verr(pat, p2, "\\N is not supported in a class") }
        return p2
    }
    // 数字：0 开头为八进制；1-9 为反向引用（多位数字按 PCRE2 规则近似校验）
    if (e == 48) {
        var j = p2
        var k = 0
        while (k < 2 && j < n && Int64(pat[j]) >= 48 && Int64(pat[j]) <= 55) { j = j + 1; k = k + 1 }
        return j
    }
    if (e >= 49 && e <= 57) {
        if (p2 < n && __w236a_isdigit(Int64(pat[p2]))) {
            if (e >= 56) { __w236a_verr(pat, p2, "reference to non-existent subpattern") }
            return p2 + 1
        }
        let num = e - 48
        if (num > groups) { __w236a_verr(pat, i + 1, "reference to non-existent subpattern") }
        return p2
    }
    // 类内非法/无意义的断言转义
    let badcls = e == 66 || e == 65 || e == 67 || e == 71 || e == 75 || e == 82 || e == 88 || e == 90 || e == 122 || e == 107
    if (incls && badcls) { __w236a_verr(pat, i + 1, "escape sequence is invalid in character class") }
    // 允许的字母转义
    let good = e == 97 || e == 98 || e == 100 || e == 101 || e == 102 || e == 104
        || e == 110 || e == 114 || e == 115 || e == 116 || e == 118 || e == 119
        || e == 120 || e == 65 || e == 66 || e == 67 || e == 68 || e == 71
        || e == 72 || e == 75 || e == 82 || e == 83 || e == 86 || e == 87
        || e == 88 || e == 90 || e == 122
    if (good) { return p2 }
    if (e == 81) {
        // \Q...\E 字面段（调用方负责语义）；这里只跳过内容
        var j = p2
        while (j + 1 < n) {
            if (Int64(pat[j]) == 92 && Int64(pat[j + 1]) == 69) { return j + 2 }
            j = j + 1
        }
        return n
    }
    if (e == 69) { return p2 }
    if (__w236a_isalpha(e)) { __w236a_verr(pat, i + 1, "unrecognized character follows \\") }
    // 其余（标点/符号）按字面转义
    return p2
}

// 校验 [start] 处的字符类；返回类结束后的位置。
func __w236a_vclass(pat: String, start: Int64, groups: Int64,
                    names: Array<String>, nnames: Int64): Int64 {
    let n = pat.size
    var j = start + 1
    if (j < n && Int64(pat[j]) == 94) { j = j + 1 }
    if (j < n && Int64(pat[j]) == 93) { j = j + 1 }
    var prev: Int64 = -1      // 1=单个字符，2=类转义/集合
    var prevch: Int64 = 0
    while (j < n) {
        let c2 = Int64(pat[j])
        if (c2 == 93) { return j + 1 }
        if (c2 == 92) {
            if (j + 1 >= n) { __w236a_verr(pat, n, "\\ at end of pattern") }
            let e2 = Int64(pat[j + 1])
            // \Q 在类内：跳过到 \E
            if (e2 == 81) {
                var k = j + 2
                var foundQ = false
                while (k + 1 < n) {
                    if (Int64(pat[k]) == 92 && Int64(pat[k + 1]) == 69) {
                        foundQ = true
                        k = k + 2
                        break
                    }
                    k = k + 1
                }
                if (!foundQ) {
                    // 未找到 \E，视为类未终止
                    __w236a_verr(pat, n, "missing terminating ] for character class")
                }
                j = k
                prev = 2
                continue
            }
            let nj = __w236a_vesc(pat, j, groups, true, names, nnames)
            // 类转义（\d/\w/\p 等）不能作为区间端点
            let iscls = e2 == 100 || e2 == 68 || e2 == 119 || e2 == 87 || e2 == 115
                || e2 == 83 || e2 == 104 || e2 == 72 || e2 == 118 || e2 == 86
                || e2 == 112 || e2 == 80 || e2 == 82 || e2 == 88
            if (iscls) { prev = 2 } else { prev = 1; prevch = 0 }
            j = nj
            continue
        }
        if (c2 == 91 && j + 1 < n && Int64(pat[j + 1]) == 58) {
            // 仅当存在 ":]" 终结符时才是 POSIX 类；否则 '[' 按字面量处理
            var k = j + 2
            var term = -1
            while (k + 1 < n) {
                if (Int64(pat[k]) == 58 && Int64(pat[k + 1]) == 93) { term = k; break }
                k = k + 1
            }
            if (term >= 0) {
                var ns = j + 2
                if (ns < term && Int64(pat[ns]) == 94) { ns = ns + 1 }
                var okp = false
                if (term > ns) { okp = __w236a_vposix(__w236a_sub(pat, ns, term)) }
                if (!okp) { __w236a_verr(pat, ns, "unknown POSIX class name") }
                j = term + 2
                prev = 2
                continue
            }
        }
        if (c2 == 45 && prev == 2) {
            __w236a_verr(pat, j, "invalid range in character class")
        }
        if (c2 == 45 && prev == 1 && j + 1 < n && Int64(pat[j + 1]) != 93) {
            // 区间：解析终点
            var k = j + 1
            var endch: Int64 = 0
            var iscls = false
            if (Int64(pat[k]) == 92) {
                if (k + 1 >= n) { __w236a_verr(pat, n, "\\ at end of pattern") }
                let e3 = Int64(pat[k + 1])
                iscls = e3 == 100 || e3 == 68 || e3 == 119 || e3 == 87 || e3 == 115
                    || e3 == 83 || e3 == 104 || e3 == 72 || e3 == 118 || e3 == 86
                    || e3 == 112 || e3 == 80 || e3 == 82 || e3 == 88
                let nk = __w236a_vesc(pat, k, groups, true, names, nnames)
                if (iscls) { __w236a_verr(pat, nk, "invalid range in character class") }
                endch = -1
                k = nk
            } else {
                endch = Int64(pat[k])
                k = k + 1
            }
            if (endch >= 0 && prevch != 0 && endch < prevch) {
                __w236a_verr(pat, k - 1, "range out of order in character class")
            }
            j = k
            prev = -1
            continue
        }
        prev = 1
        prevch = c2
        j = j + 1
    }
    __w236a_verr(pat, n, "missing terminating ] for character class")
    return n
}

// 解析 (?<...> / (?P<...> 的名字；返回 '>' 后的位置；出错即抛。
func __w236a_vname(pat: String, nameStart: Int64, names: Array<String>, nnames: Int64, namedOut: Array<Int64>): Int64 {
    let n = pat.size
    var j = nameStart
    while (j < n && Int64(pat[j]) != 62) {
        if (!__w236a_isnamch(Int64(pat[j]))) {
            __w236a_verr(pat, j, "syntax error in subpattern name (missing terminator?)")
        }
        j = j + 1
    }
    if (j >= n) { __w236a_verr(pat, n, "syntax error in subpattern name (missing terminator?)") }
    if (j == nameStart) { __w236a_verr(pat, j, "subpattern name expected") }
    if (__w236a_isdigit(Int64(pat[nameStart]))) {
        __w236a_verr(pat, nameStart, "subpattern name must start with a non-digit")
    }
    let nm = __w236a_sub(pat, nameStart, j)
    var k = 0
    while (k < nnames) {
        if (names[k] == nm) {
            __w236a_verr(pat, j + 1, "two named subpatterns have the same name (PCRE2_DUPNAMES not set)")
        }
        k = k + 1
    }
    if (nnames < names.size) { names[nnames] = nm }
    namedOut[0] = nnames + 1
    return j + 1
}

func __w236a_validate(pat: String): Unit {
    let n = pat.size
    let groups = __w236a_count_groups(pat, 0, n)
    let names = Array<String>(n + 1, repeat: "")
    var nnames: Int64 = 0
    var i: Int64 = 0
    var depth: Int64 = 0
    var canRep = false
    var qsuf: Int64 = 0     // 0 无；1 刚出现量词（允许一个 ?/+ 后缀）；2 后缀已用
    while (i < n) {
        let ch = Int64(pat[i])
        if (ch == 92) {
            if (i + 1 >= n) { __w236a_verr(pat, n, "\\ at end of pattern") }
            let e = Int64(pat[i + 1])
            if (e == 81) {
                // \Q...\E：内容为字面量；canRep 取决于内容是否为空
                var j = i + 2
                var found = false
                while (j + 1 < n) {
                    if (Int64(pat[j]) == 92 && Int64(pat[j + 1]) == 69) { found = true; break }
                    j = j + 1
                }
                var end = n
                if (found) { end = j }
                canRep = end > i + 2
                qsuf = 0
                if (found) { i = j + 2 } else { i = n }
            } else {
                let nj = __w236a_vesc(pat, i, groups, false, names, nnames)
                let assertion = e == 98 || e == 66 || e == 65 || e == 90 || e == 122 || e == 71 || e == 75
                canRep = !assertion
                qsuf = 0
                i = nj
            }
        } else if (ch == 40) {
            if (i + 1 < n && Int64(pat[i + 1]) == 63) {
                if (i + 2 >= n) { __w236a_verr(pat, n, "missing closing parenthesis"); return }
                let k = Int64(pat[i + 2])
                if (k == 58) { i = i + 3; depth = depth + 1; canRep = true; qsuf = 0 }
                else if (k == 61 || k == 33) { i = i + 3; depth = depth + 1; canRep = true; qsuf = 0 }
                else if (k == 62) { i = i + 3; depth = depth + 1; canRep = true; qsuf = 0 }
                else if (k == 124) { i = i + 3; depth = depth + 1; canRep = true; qsuf = 0 }
                else if (k == 60) {
                    if (i + 3 >= n) { __w236a_verr(pat, n, "subpattern name expected") }
                    let k2 = Int64(pat[i + 3])
                    if (k2 == 61 || k2 == 33) { i = i + 4; depth = depth + 1; canRep = true; qsuf = 0 }
                    else {
                        let out = Array<Int64>(1, repeat: 0)
                        let after = __w236a_vname(pat, i + 3, names, nnames, out)
                        nnames = out[0]
                        depth = depth + 1
                        canRep = true
                        qsuf = 0
                        i = after
                    }
                } else if (k == 80) {
                    if (i + 3 >= n) { __w236a_verr(pat, n, "missing closing parenthesis") }
                    let k2 = Int64(pat[i + 3])
                    if (k2 == 60) {
                        let out = Array<Int64>(1, repeat: 0)
                        let after = __w236a_vname(pat, i + 4, names, nnames, out)
                        nnames = out[0]
                        depth = depth + 1
                        canRep = true
                        qsuf = 0
                        i = after
                    } else {
                        // (?P=name) / (?P>name) 子程序引用：校验名字存在
                        var j = i + 3
                        while (j < n && Int64(pat[j]) != 41 && Int64(pat[j]) != 58) { j = j + 1 }
                        if (j >= n) { __w236a_verr(pat, n, "missing closing parenthesis") }
                        if (k2 == 61 || k2 == 62) {
                            __w236a_vchkname(pat, i + 4, j, names, nnames)
                        }
                        if (Int64(pat[j]) == 58) { i = j + 1; depth = depth + 1 } else { i = j + 1 }
                        canRep = true
                        qsuf = 0
                    }
                } else if (k == 35) {
                    // (?# 注释
                    var j = i + 3
                    while (j < n && Int64(pat[j]) != 41) { j = j + 1 }
                    if (j >= n) { __w236a_verr(pat, n, "missing ) after (?# comment") }
                    i = j + 1
                    canRep = false
                    qsuf = 0
                } else if (k == 40) {
                    // (?( 条件：数字条件须引用已存在子模式
                    var cj = i + 3
                    var cnum: Int64 = 0
                    var chd = false
                    while (cj < n && __w236a_isdigit(Int64(pat[cj]))) {
                        cnum = cnum * 10 + (Int64(pat[cj]) - 48)
                        chd = true
                        cj = cj + 1
                    }
                    if (chd && cj < n && Int64(pat[cj]) == 41 && cnum > groups) {
                        __w236a_verr(pat, i + 2, "reference to non-existent subpattern")
                    }
                    var j = i + 3
                    var d2: Int64 = 1
                    while (j < n && d2 > 0) {
                        let c2 = Int64(pat[j])
                        if (c2 == 92) { j = j + 2 }
                        else if (c2 == 40) { d2 = d2 + 1; j = j + 1 }
                        else if (c2 == 41) { d2 = d2 - 1; j = j + 1 }
                        else { j = j + 1 }
                    }
                    if (j > n) { __w236a_verr(pat, n, "missing closing parenthesis") }
                    i = j
                    depth = depth + 1
                    canRep = true
                    qsuf = 0
                } else if (k == 82 || __w236a_isdigit(k) || k == 43 || k == 45 || k == 38) {
                    // 递归 / 子程序调用 (?R) (?1) (?&name) 等：跳到 ')'
                    var j = i + 2
                    while (j < n && Int64(pat[j]) != 41) { j = j + 1 }
                    if (j >= n) { __w236a_verr(pat, n, "missing closing parenthesis") }
                    i = j + 1
                    canRep = true
                    qsuf = 0
                } else if (__w236a_isalpha(k) || k == 45 || k == 94) {
                    // 选项组 (?imsx-imsxa) / (?i:...)
                    var j = i + 2
                    var bad = false
                    var closed = false
                    var colon = false
                    while (j < n) {
                        let c2 = Int64(pat[j])
                        if (c2 == 41) { closed = true; break }
                        if (c2 == 58) { colon = true; break }
                        let okopt = c2 == 105 || c2 == 109 || c2 == 110 || c2 == 115 || c2 == 120
                            || c2 == 74 || c2 == 85 || c2 == 88 || c2 == 97
                            || c2 == 45 || c2 == 94
                        if (!okopt) { bad = true; break }
                        j = j + 1
                    }
                    if (bad) { __w236a_verr(pat, j, "unrecognized character after (? or (?-") }
                    if (j >= n) { __w236a_verr(pat, n, "missing closing parenthesis") }
                    if (closed) { i = j + 1; canRep = false; qsuf = 0 }
                    else { i = j + 1; depth = depth + 1; canRep = true; qsuf = 0 }
                } else {
                    __w236a_verr(pat, i + 2, "unrecognized character after (? or (?-")
                }
            } else if (i + 1 < n && Int64(pat[i + 1]) == 42) {
                // (*VERB)
                var j = i + 2
                while (j < n && Int64(pat[j]) != 41 && Int64(pat[j]) != 58) { j = j + 1 }
                var vn = ""
                if (j > i + 2) { vn = __w236a_sub(pat, i + 2, j) }
                let okv = __w236a_vverb(vn)
                if (!okv) {
                    var eoff = n
                    if (j < n && Int64(pat[j]) == 41) { eoff = j }
                    __w236a_verr(pat, eoff, "(*VERB) not recognized or malformed")
                }
                if (j < n && Int64(pat[j]) == 58) { i = j + 1; depth = depth + 1 } else { i = j + 1 }
                canRep = false
                qsuf = 0
            } else {
                i = i + 1
                depth = depth + 1
                canRep = false
                qsuf = 0
            }
        } else if (ch == 41) {
            if (depth == 0) { __w236a_verr(pat, i, "unmatched closing parenthesis") }
            depth = depth - 1
            i = i + 1
            canRep = true
            qsuf = 0
        } else if (ch == 91) {
            let after = __w236a_vclass(pat, i, groups, names, nnames)
            i = after
            canRep = true
            qsuf = 0
        } else if (ch == 42 || ch == 43 || ch == 63) {
            if (qsuf == 1 && (ch == 63 || ch == 43)) {
                i = i + 1
                qsuf = 2
                canRep = false
            } else if (!canRep) {
                __w236a_verr(pat, i, "quantifier does not follow a repeatable item")
            } else {
                i = i + 1
                qsuf = 1
                canRep = false
            }
        } else if (ch == 123) {
            var j = i + 1
            var v1: Int64 = 0
            var v2: Int64 = 0
            var d1 = false
            var d2 = false
            var big = false
            var bigoff: Int64 = 0
            while (j < n && __w236a_isdigit(Int64(pat[j]))) {
                v1 = v1 * 10 + (Int64(pat[j]) - 48)
                d1 = true
                if (v1 > 65535 && !big) { big = true; bigoff = j + 1 }
                j = j + 1
            }
            var comma = false
            if (j < n && Int64(pat[j]) == 44) {
                comma = true
                j = j + 1
                while (j < n && __w236a_isdigit(Int64(pat[j]))) {
                    v2 = v2 * 10 + (Int64(pat[j]) - 48)
                    d2 = true
                    if (v2 > 65535 && !big) { big = true; bigoff = j + 1 }
                    j = j + 1
                }
            }
            if (d1 && j < n && Int64(pat[j]) == 125) {
                if (big) { __w236a_verr(pat, bigoff, "number too big in {} quantifier") }
                if (comma && d2 && v2 < v1) {
                    __w236a_verr(pat, j, "numbers out of order in {} quantifier")
                }
                if (qsuf != 0 || !canRep) {
                    __w236a_verr(pat, j, "quantifier does not follow a repeatable item")
                }
                i = j + 1
                qsuf = 1
                canRep = false
            } else {
                i = i + 1
                canRep = true
                qsuf = 0
            }
        } else if (ch == 124) {
            i = i + 1
            canRep = false
            qsuf = 0
        } else if (ch == 94 || ch == 36) {
            i = i + 1
            canRep = false
            qsuf = 0
        } else {
            i = i + 1
            canRep = true
            qsuf = 0
        }
    }
    if (depth > 0) { __w236a_verr(pat, n, "missing closing parenthesis") }
}

// 把 \Q...\E 字面段展开为逐字转义（保持其后量词绑定到引用段最后一个字符）。
func __w236a_escape_literal(s: String, a: Int64, b: Int64): String {
    let sb = StringBuilder()
    var i = a
    while (i < b) {
        let c = Int64(s[i])
        if (c >= 128) {
            var j = i
            while (j < b && Int64(s[j]) >= 128) { j = j + 1 }
            sb.append(s[i..j])
            i = j
        } else if (__w236a_isalpha(c) || __w236a_isdigit(c)) {
            sb.append(s[i..i + 1])
            i = i + 1
        } else {
            sb.append("\\")
            sb.append(s[i..i + 1])
            i = i + 1
        }
    }
    return sb.toString()
}
func __w236a_unquote(pat: String): String {
    let n = pat.size
    var i = 0
    let sb = StringBuilder()
    while (i < n) {
        if (Int64(pat[i]) == 92 && i + 1 < n && Int64(pat[i + 1]) == 81) {
            var j = i + 2
            var end = n
            var after = n
            while (j + 1 < n) {
                if (Int64(pat[j]) == 92 && Int64(pat[j + 1]) == 69) { end = j; after = j + 2; break }
                j = j + 1
            }
            sb.append(__w236a_escape_literal(pat, i + 2, end))
            i = after
        } else {
            var j = i
            while (j < n) {
                if (Int64(pat[j]) == 92 && j + 1 < n && Int64(pat[j + 1]) == 81) { break }
                j = j + 1
            }
            sb.append(pat[i..j])
            i = j
        }
    }
    return sb.toString()
}

func __w236a_compile(pat: String): __W236aComp {
    __w236a_validate(pat)
    let c = __W236aC(__w236a_unquote(pat))
    __w236a_emit(c, 5, 0, 0)
    __w236a_alt(c)
    __w236a_emit(c, 5, 1, 0)
    __w236a_emit(c, 6, 0, 0)
    return __W236aComp(c.pr.arr(), c.rg.arr(), c.ng, c.nl, c.nm, c.nmi, c.nn)
}

func __w236a_swapb(b: Int64): Int64 {
    if (b >= 65 && b <= 90) { return b + 32 }
    if (b >= 97 && b <= 122) { return b - 32 }
    return b
}

func __w236a_inranges(rg: Array<Int64>, start: Int64, count: Int64, b: Int64, ic: Bool): Bool {
    var k = 0
    while (k < count) {
        let lo = rg[start + 2 * k]
        let hi = rg[start + 2 * k + 1]
        if (b >= lo && b <= hi) { return true }
        if (ic) {
            let b2 = __w236a_swapb(b)
            if (b2 != b && b2 >= lo && b2 <= hi) { return true }
        }
        k = k + 1
    }
    return false
}

func __w236a_isword(b: Int64): Bool {
    if (b >= 48 && b <= 57) { return true }
    if (b >= 65 && b <= 90) { return true }
    if (b >= 97 && b <= 122) { return true }
    if (b == 95) { return true }
    return false
}

func __w236a_eqb(pr: Array<Int64>, s: String, pos: Int64, code: Int64, ic: Bool): Bool {
    let b = Int64(s[pos])
    if (b == code) { return true }
    if (ic && __w236a_swapb(b) == code) { return true }
    return false
}

// 回溯 VM：成功返回 caps（长度 2*(ng+1)，未参与组为 -1），失败返回空数组。
// w237a: nl 为循环点个数；lp 记录每个循环本次迭代起点，用于空迭代检测。
func __w236a_run(pr: Array<Int64>, rg: Array<Int64>, ng: Int64, nl: Int64,
                 ic: Bool, ml: Bool,
                 s: String, start: Int64, startPc: Int64): Array<Int64> {
    let capsLen = 2 * (ng + 1)
    let caps = Array<Int64>(capsLen, repeat: -1)
    let lp = Array<Int64>(nl, repeat: -1)
    let w = 2 + capsLen
    let st = __W236aIL(64)
    var pc = startPc
    var pos = start
    var failed = false
    while (true) {
        if (failed) {
            if (st.len() == 0) { return Array<Int64>(0, repeat: 0) }
            let base = st.len() - w
            pc = st.get(base)
            pos = st.get(base + 1)
            var k = 0
            while (k < capsLen) {
                caps[k] = st.get(base + 2 + k)
                k = k + 1
            }
            st.trunc(base)
            failed = false
            // w237a: 负 pc 为循环迭代标记（不可恢复状态），跳过继续回退
            if (pc < 0) { failed = true }
        } else {
            let op = pr[pc * 3]
            let x = pr[pc * 3 + 1]
            let y = pr[pc * 3 + 2]
            if (op == 0) {
                if (pos < s.size && __w236a_eqb(pr, s, pos, x, ic)) { pos = pos + 1; pc = pc + 1 }
                else { failed = true }
            } else if (op == 1) {
                if (pos < s.size && Int64(s[pos]) != 10) { pos = pos + 1; pc = pc + 1 }
                else { failed = true }
            } else if (op == 2) {
                if (pos < s.size && __w236a_inranges(rg, x, y, Int64(s[pos]), ic)) { pos = pos + 1; pc = pc + 1 }
                else { failed = true }
            } else if (op == 16) {
                if (pos < s.size && !__w236a_inranges(rg, x, y, Int64(s[pos]), ic)) { pos = pos + 1; pc = pc + 1 }
                else { failed = true }
            } else if (op == 3) {
                st.push(y)
                st.push(pos)
                var k = 0
                while (k < capsLen) { st.push(caps[k]); k = k + 1 }
                pc = x
            } else if (op == 22) {
                // 循环体入口：压入迭代起点标记（可按 id 在栈中检索）
                st.push(-(x + 1))
                st.push(pos)
                var k2 = 0
                while (k2 < capsLen) { st.push(caps[k2]); k2 = k2 + 1 }
                pc = pc + 1
            } else if (op == 23) {
                // 循环体出口：与本次迭代起点比较；未前进则结束循环（跳到紧随其后的
                // 退出分支），迭代体内的回溯选择仍留在栈上供后续回退。
                let mk = -(y + 1)
                var foundM = false
                var startP = 0
                var bidx = st.len() - w
                while (bidx >= 0) {
                    if (st.get(bidx) == mk) { startP = st.get(bidx + 1); foundM = true; break }
                    bidx = bidx - w
                }
                if (foundM && pos == startP) { pc = pc + 1 } else { pc = x }
            } else if (op == 4) {
                pc = x
            } else if (op == 5) {
                caps[x] = pos
                pc = pc + 1
            } else if (op == 6) {
                return caps
            } else if (op == 7) {
                var ok = pos == 0
                if (!ok && ml && pos > 0 && Int64(s[pos - 1]) == 10) { ok = true }
                if (ok) { pc = pc + 1 } else { failed = true }
            } else if (op == 8) {
                var ok = pos == s.size
                if (!ok) {
                    if (ml) {
                        if (pos < s.size && Int64(s[pos]) == 10) { ok = true }
                    } else {
                        if (pos == s.size - 1 && Int64(s[pos]) == 10) { ok = true }
                    }
                }
                if (ok) { pc = pc + 1 } else { failed = true }
            } else if (op == 12) {
                if (pos == 0) { pc = pc + 1 } else { failed = true }
            } else if (op == 13) {
                if (pos == s.size) { pc = pc + 1 } else { failed = true }
            } else if (op == 9) {
                let gs = caps[2 * x]
                let ge = caps[2 * x + 1]
                if (gs < 0 || ge < 0 || ge < gs) {
                    failed = true
                } else {
                    let glen = ge - gs
                    if (pos + glen > s.size) {
                        failed = true
                    } else {
                        var k = 0
                        var m = true
                        while (k < glen) {
                            if (!__w236a_eqb(pr, s, pos + k, Int64(s[gs + k]), ic)) { m = false; break }
                            k = k + 1
                        }
                        if (m) { pos = pos + glen; pc = pc + 1 } else { failed = true }
                    }
                }
            } else if (op == 10 || op == 11) {
                var before = false
                var after = false
                if (pos > 0) { before = __w236a_isword(Int64(s[pos - 1])) }
                if (pos < s.size) { after = __w236a_isword(Int64(s[pos])) }
                let bnd = before != after
                if ((op == 10 && bnd) || (op == 11 && !bnd)) { pc = pc + 1 } else { failed = true }
            } else if (op == 14 || op == 15) {
                let saved = caps[1]
                let sub = __w236a_run(pr, rg, ng, nl, ic, ml, s, pos, x)
                caps[1] = saved
                let matched = sub.size > 0
                if ((op == 14 && matched) || (op == 15 && !matched)) { pc = y } else { failed = true }
            } else if (op == 18 || op == 20) {
                let maxlen = pr[x * 3 + 1]
                var low = pos - maxlen
                if (low < 0) { low = 0 }
                var s0 = pos
                var found = false
                while (s0 >= low) {
                    let sub = __w236a_run(pr, rg, ng, nl, ic, ml, s, s0, x + 1)
                    if (sub.size > 0 && sub[1] == pos) { found = true; break }
                    s0 = s0 - 1
                }
                if ((op == 18 && found) || (op == 20 && !found)) { pc = y } else { failed = true }
            } else {
                failed = true
            }
        }
    }
}

func __w236a_find(pr: Array<Int64>, rg: Array<Int64>, ng: Int64, nl: Int64,
                  ic: Bool, ml: Bool, s: String, from: Int64): Array<Int64> {
    var p = from
    if (p < 0) { p = 0 }
    while (p <= s.size) {
        let caps = __w236a_run(pr, rg, ng, nl, ic, ml, s, p, 0)
        if (caps.size > 0) { return caps }
        p = p + 1
    }
    return Array<Int64>(0, repeat: 0)
}

func __w236a_md(s: String, caps: Array<Int64>, ng: Int64): MatchData {
    let n = ng + 1
    let st = Array<Int64>(n, repeat: -1)
    let en = Array<Int64>(n, repeat: -1)
    var k = 0
    while (k < n) {
        st[k] = caps[2 * k]
        en[k] = caps[2 * k + 1]
        k = k + 1
    }
    return MatchData(s, st, en)
}

func __w236a_len(x: Int64): Int64 { return x }

func __w236a_replace_all(pr: Array<Int64>, rg: Array<Int64>, ng: Int64, nl: Int64,
                         ic: Bool, ml: Bool, s: String, repl: String, limit: Int64): String {
    if (limit == 0) { return s }
    let sb = StringBuilder()
    var off = 0
    var scan = 0
    var count = 0
    while (scan <= s.size) {
        if (limit > 0 && count >= limit) { break }
        let caps = __w236a_find(pr, rg, ng, nl, ic, ml, s, scan)
        if (caps.size == 0) { break }
        let a = caps[0]
        let b = caps[1]
        if (a < off) { break }
        sb.append(s[off..a])
        sb.append(repl)
        off = b
        count = count + 1
        if (b <= scan) { scan = b + 1 } else { scan = b }
    }
    if (off <= s.size) { sb.append(s[off..]) }
    return sb.toString()
}

func __w236a_split(pr: Array<Int64>, rg: Array<Int64>, ng: Int64, nl: Int64,
                   ic: Bool, ml: Bool, s: String, limit: Int64): Array<String> {
    var off = 0
    var count = 0
    let parts = __W236aParts()
    var scan = 0
    while (scan <= s.size) {
        if (limit > 0 && count >= limit - 1) { break }
        let caps = __w236a_find(pr, rg, ng, nl, ic, ml, s, scan)
        if (caps.size == 0) { break }
        let a = caps[0]
        let b = caps[1]
        parts.add(s[off..a])
        off = b
        count = count + 1
        if (b <= scan) { scan = b + 1 } else { scan = b }
    }
    parts.add(s[off..])
    return parts.arr()
}

class __W236aParts {
    var b: Array<String>
    var n: Int64
    public init() {
        b = Array<String>(8, repeat: "")
        n = 0
    }
    public func add(v: String): Unit {
        if (n >= b.size) {
            let nb = Array<String>(b.size * 2, repeat: "")
            var i = 0
            while (i < n) { nb[i] = b[i]; i = i + 1 }
            b = nb
        }
        b[n] = v
        n = n + 1
    }
    public func arr(): Array<String> {
        let a = Array<String>(n, repeat: "")
        var i = 0
        while (i < n) { a[i] = b[i]; i = i + 1 }
        return a
    }
}

class Position {
    public var start: Int64
    public var end: Int64
    public init(s: Int64, e: Int64) {
        start = s
        end = e
    }
}

class MatchData <: ToString {
    var inp: String
    var st: Array<Int64>
    var en: Array<Int64>
    public init(inp: String, st: Array<Int64>, en: Array<Int64>) {
        this.inp = inp
        this.st = st
        this.en = en
    }
    public func matchString(): String {
        let a = st[0]
        let b = en[0]
        if (a < 0 || b < 0 || b < a) { return "" }
        if (b > inp.size) { return "" }
        return inp[a..b]
    }
    public func matchString(group: Int64): String {
        if (group < 0 || group >= st.size) { return "" }
        let a = st[group]
        let b = en[group]
        if (a < 0 || b < 0 || b < a) { return "" }
        if (b > inp.size) { return "" }
        return inp[a..b]
    }
    public func matchPosition(): Position {
        return Position(st[0], en[0])
    }
    public func matchPosition(group: Int64): Position {
        if (group < 0 || group >= st.size) { return Position(-1, -1) }
        return Position(st[group], en[group])
    }
    public func groupNumber(): Int64 { return st.size - 1 }
    public func groupCount(): Int64 { return st.size - 1 }
    public func toString(): String { return matchString() }
}

class RegexOption <: ToString {
    public var ic: Bool = false
    public var ml: Bool = false
    public init() {}
    public func ignoreCase(): RegexOption { ic = true; return this }
    public func multiLine(): RegexOption { ml = true; return this }
    public func toString(): String {
        if (ic && ml) { return "IGNORECASE,MULTILINE" }
        if (ic) { return "IGNORECASE" }
        if (ml) { return "MULTILINE" }
        return "NORMAL"
    }
}

class Regex {
    var pat: String
    var ic: Bool
    var ml: Bool
    var pr: Array<Int64>
    var rg: Array<Int64>
    var ng: Int64
    var nl: Int64
    var nm: Array<String>
    var nmi: Array<Int64>
    var nn: Int64
    public init(pattern: String) {
        pat = pattern
        ic = false
        ml = false
        let cp = __w236a_compile(pattern)
        pr = cp.pr
        rg = cp.rg
        ng = cp.ng
        nl = cp.nl
        nm = cp.nm
        nmi = cp.nmi
        nn = cp.nn
    }
    public init(pattern: String, option: RegexOption) {
        pat = pattern
        ic = option.ic
        ml = option.ml
        let cp = __w236a_compile(pattern)
        pr = cp.pr
        rg = cp.rg
        ng = cp.ng
        nl = cp.nl
        nm = cp.nm
        nmi = cp.nmi
        nn = cp.nn
    }
    public func string(): String { return pat }
    public func matcher(input: String): Matcher { return Matcher(this, input) }
    public func matches(input: String): Bool {
        let caps = __w236a_find(pr, rg, ng, nl, ic, ml, input, 0)
        return caps.size > 0
    }
    public func find(input: String): Option<MatchData> {
        let caps = __w236a_find(pr, rg, ng, nl, ic, ml, input, 0)
        if (caps.size == 0) { return None }
        return Some(__w236a_md(input, caps, ng))
    }
    public func findAll(input: String): Array<MatchData> {
        let parts = __W236aMD()
        var scan = 0
        while (scan <= input.size) {
            let caps = __w236a_find(pr, rg, ng, nl, ic, ml, input, scan)
            if (caps.size == 0) { break }
            parts.add(__w236a_md(input, caps, ng))
            let b = caps[1]
            if (b <= scan) { scan = b + 1 } else { scan = b }
        }
        return parts.arr()
    }
    public func replace(input: String, replacement: String): String {
        return replace(input, replacement, 0)
    }
    public func replace(input: String, replacement: String, index: Int64): String {
        let caps = __w236a_find(pr, rg, ng, nl, ic, ml, input, index)
        if (caps.size == 0) { return input }
        let a = caps[0]
        let b = caps[1]
        let sb = StringBuilder()
        sb.append(input[0..a])
        sb.append(replacement)
        sb.append(input[b..])
        return sb.toString()
    }
    public func replaceAll(input: String, replacement: String): String {
        return __w236a_replace_all(pr, rg, ng, nl, ic, ml, input, replacement, -1)
    }
    public func replaceAll(input: String, replacement: String, limit: Int64): String {
        return __w236a_replace_all(pr, rg, ng, nl, ic, ml, input, replacement, limit)
    }
    public func split(input: String): Array<String> {
        return __w236a_split(pr, rg, ng, nl, ic, ml, input, -1)
    }
    public func split(input: String, limit: Int64): Array<String> {
        return __w236a_split(pr, rg, ng, nl, ic, ml, input, limit)
    }
}

class __W236aMD {
    var b: Array<MatchData>
    var n: Int64
    public init() {
        b = Array<MatchData>(8, repeat: __w236a_md("", Array<Int64>(2, repeat: -1), 0))
        n = 0
    }
    public func add(v: MatchData): Unit {
        if (n >= b.size) {
            let nb = Array<MatchData>(b.size * 2, repeat: __w236a_md("", Array<Int64>(2, repeat: -1), 0))
            var i = 0
            while (i < n) { nb[i] = b[i]; i = i + 1 }
            b = nb
        }
        b[n] = v
        n = n + 1
    }
    public func arr(): Array<MatchData> {
        let a = Array<MatchData>(n, repeat: __w236a_md("", Array<Int64>(2, repeat: -1), 0))
        var i = 0
        while (i < n) { a[i] = b[i]; i = i + 1 }
        return a
    }
}

class Matcher {
    var input: String
    var regex: Regex
    var begin: Int64
    var end: Int64
    var offset: Int64
    var repStr: String = ""
    var hasRep: Bool = false
    var repOff: Int64 = 0
    public init(regex: Regex, input: String) {
        this.regex = regex
        this.input = input
        begin = 0
        end = input.size
        offset = 0
    }
    func findFromBegin(): Option<MatchData> {
        let caps = __w236a_find(regex.pr, regex.rg, regex.ng, regex.nl, regex.ic, regex.ml, input, begin)
        if (caps.size == 0) { return None }
        return Some(__w236a_md(input, caps, regex.ng))
    }
    public func fullMatch(): Option<MatchData> {
        let md = findFromBegin()
        if (let Some(m) <- md) {
            if (m.matchString().size == input.size) { return Some(m) }
        }
        return None
    }
    public func matchStart(): Option<MatchData> {
        let md = findFromBegin()
        if (let Some(m) <- md) {
            let t = m.matchString()
            if (t.size <= input.size && input[0..t.size] == t) { return Some(m) }
        }
        return None
    }
    public func find(): Option<MatchData> {
        let caps = __w236a_find(regex.pr, regex.rg, regex.ng, regex.nl, regex.ic, regex.ml, input, offset)
        if (caps.size == 0) {
            if (offset <= input.size) { offset = input.size + 1 }
            return None
        }
        let a = caps[0]
        let b = caps[1]
        if (offset == b) { offset = b + 1 } else { offset = b }
        if (begin <= a && end >= b) { return Some(__w236a_md(input, caps, regex.ng)) }
        return None
    }
    public func find(index: Int64): Option<MatchData> {
        if (index < 0 || index >= input.size) {
            return None
        }
        begin = index
        end = input.size
        offset = index
        return find()
    }
    public func findAll(): Option<Array<MatchData>> {
        let arr = regex.findAll(input)
        if (arr.size == 0) { return None }
        return Some(arr)
    }
    public func allCount(): Int64 {
        var off = begin
        var c = 0
        while (off <= end && off <= input.size) {
            let caps = __w236a_find(regex.pr, regex.rg, regex.ng, regex.nl, regex.ic, regex.ml, input, off)
            if (caps.size == 0) { break }
            if (caps[0] > end) { break }
            c = c + 1
            if (caps[1] <= off) { off = caps[1] + 1 } else { off = caps[1] }
        }
        return c
    }
    public func replace(replacement: String): String {
        var replaced = input
        if (hasRep) { replaced = repStr }
        let caps = __w236a_find(regex.pr, regex.rg, regex.ng, regex.nl, regex.ic, regex.ml, input, begin)
        if (caps.size == 0) { return replaced }
        let a = caps[0]
        let b = caps[1]
        begin = b
        let matchLen = b - a
        let replaceStart = a + repOff
        let replaceEnd = b + repOff
        let sb = StringBuilder()
        sb.append(replaced[0..replaceStart])
        sb.append(replacement)
        repOff = repOff + replacement.size - matchLen
        sb.append(replaced[replaceEnd..])
        let out = sb.toString()
        repStr = out
        hasRep = true
        return out
    }
    public func replace(replacement: String, index: Int64): String {
        if (index < 0 || index >= input.size) { return input }
        begin = index
        end = input.size
        offset = index
        return regex.replace(input, replacement, index)
    }
    public func replaceAll(replacement: String): String {
        return regex.replaceAll(input, replacement, -1)
    }
    public func replaceAll(replacement: String, limit: Int64): String {
        return regex.replaceAll(input, replacement, limit)
    }
    public func split(): Array<String> { return regex.split(input) }
    public func split(limit: Int64): Array<String> { return regex.split(input, limit) }
    public func setRegion(beginIndex: Int64, endIndex: Int64): Matcher {
        if (beginIndex < 0 || beginIndex > input.size) { return this }
        if (endIndex < 0 || endIndex > input.size) { return this }
        if (beginIndex > endIndex) { return this }
        begin = beginIndex
        end = endIndex
        offset = beginIndex
        return this
    }
    public func region(): Position { return Position(begin, end) }
    public func resetRegion(): Matcher {
        begin = 0
        end = input.size
        offset = 0
        hasRep = false
        repStr = ""
        repOff = 0
        return this
    }
    public func resetString(input: String): Matcher {
        this.input = input
        begin = 0
        end = input.size
        offset = 0
        hasRep = false
        repStr = ""
        repOff = 0
        return this
    }
    public func getString(): String { return input }
}
