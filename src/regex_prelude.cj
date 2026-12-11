// w236a: std.regex 的最小通用实现（注入到使用 Regex/Matcher 的程序中）。
// 语义按官方 std.regex 源码与 cjc 实测对齐；正则引擎为字节级回溯 VM。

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
    var pr: __W236aIL
    var rg: __W236aIL
    public init(s: String) {
        this.s = s
        i = 0
        ng = 0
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
    public init(pr: Array<Int64>, rg: Array<Int64>, ng: Int64) {
        this.pr = pr
        this.rg = rg
        this.ng = ng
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
                while (c.peek() >= 0 && c.peek() != 62) { c.adv() }
                if (c.peek() == 62) { c.adv() }
                c.ng = c.ng + 1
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
                while (c.peek() >= 0 && c.peek() != 62) { c.adv() }
                if (c.peek() == 62) { c.adv() }
                c.ng = c.ng + 1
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
            let sp = __w236a_emit(c, 3, 0, 0)
            let body = c.pr.len() / 3
            c.i = atomStart
            c.ng = grp
            __w236a_atom(c)
            __w236a_emit(c, 4, sp, 0)
            let out = c.pr.len() / 3
            if (lazy) { __w236a_setx(c, sp, out); __w236a_sety(c, sp, body) }
            else { __w236a_setx(c, sp, body); __w236a_sety(c, sp, out) }
        } else if (op == 43) {
            let body = c.pr.len() / 3
            c.i = atomStart
            c.ng = grp
            __w236a_atom(c)
            let sp = __w236a_emit(c, 3, 0, 0)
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
                let sp = __w236a_emit(c, 3, 0, 0)
                let body = c.pr.len() / 3
                c.i = atomStart
                c.ng = grp
                __w236a_atom(c)
                __w236a_emit(c, 4, sp, 0)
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
                if (Int64(s[i]) == 92) { i = i + 2 } else { i = i + 1 }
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

func __w236a_compile(pat: String): __W236aComp {
    let c = __W236aC(pat)
    __w236a_emit(c, 5, 0, 0)
    __w236a_alt(c)
    __w236a_emit(c, 5, 1, 0)
    __w236a_emit(c, 6, 0, 0)
    return __W236aComp(c.pr.arr(), c.rg.arr(), c.ng)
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
func __w236a_run(pr: Array<Int64>, rg: Array<Int64>, ng: Int64, ic: Bool, ml: Bool,
                 s: String, start: Int64, startPc: Int64): Array<Int64> {
    let capsLen = 2 * (ng + 1)
    let caps = Array<Int64>(capsLen, repeat: -1)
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
            if (pc < 0) { return Array<Int64>(0, repeat: 0) }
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
                let sub = __w236a_run(pr, rg, ng, ic, ml, s, pos, x)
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
                    let sub = __w236a_run(pr, rg, ng, ic, ml, s, s0, x + 1)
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

func __w236a_find(pr: Array<Int64>, rg: Array<Int64>, ng: Int64, ic: Bool, ml: Bool,
                  s: String, from: Int64): Array<Int64> {
    var p = from
    if (p < 0) { p = 0 }
    while (p <= s.size) {
        let caps = __w236a_run(pr, rg, ng, ic, ml, s, p, 0)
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

func __w236a_replace_all(pr: Array<Int64>, rg: Array<Int64>, ng: Int64, ic: Bool, ml: Bool,
                         s: String, repl: String, limit: Int64): String {
    if (limit == 0) { return s }
    let sb = StringBuilder()
    var off = 0
    var scan = 0
    var count = 0
    while (scan <= s.size) {
        if (limit > 0 && count >= limit) { break }
        let caps = __w236a_find(pr, rg, ng, ic, ml, s, scan)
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

func __w236a_split(pr: Array<Int64>, rg: Array<Int64>, ng: Int64, ic: Bool, ml: Bool,
                   s: String, limit: Int64): Array<String> {
    var off = 0
    var count = 0
    let parts = __W236aParts()
    var scan = 0
    while (scan <= s.size) {
        if (limit > 0 && count >= limit - 1) { break }
        let caps = __w236a_find(pr, rg, ng, ic, ml, s, scan)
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
    public init(pattern: String) {
        pat = pattern
        ic = false
        ml = false
        let cp = __w236a_compile(pattern)
        pr = cp.pr
        rg = cp.rg
        ng = cp.ng
    }
    public init(pattern: String, option: RegexOption) {
        pat = pattern
        ic = option.ic
        ml = option.ml
        let cp = __w236a_compile(pattern)
        pr = cp.pr
        rg = cp.rg
        ng = cp.ng
    }
    public func string(): String { return pat }
    public func matcher(input: String): Matcher { return Matcher(this, input) }
    public func matches(input: String): Bool {
        let caps = __w236a_find(pr, rg, ng, ic, ml, input, 0)
        return caps.size > 0
    }
    public func find(input: String): Option<MatchData> {
        let caps = __w236a_find(pr, rg, ng, ic, ml, input, 0)
        if (caps.size == 0) { return None }
        return Some(__w236a_md(input, caps, ng))
    }
    public func findAll(input: String): Array<MatchData> {
        let parts = __W236aMD()
        var scan = 0
        while (scan <= input.size) {
            let caps = __w236a_find(pr, rg, ng, ic, ml, input, scan)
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
        let caps = __w236a_find(pr, rg, ng, ic, ml, input, index)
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
        return __w236a_replace_all(pr, rg, ng, ic, ml, input, replacement, -1)
    }
    public func replaceAll(input: String, replacement: String, limit: Int64): String {
        return __w236a_replace_all(pr, rg, ng, ic, ml, input, replacement, limit)
    }
    public func split(input: String): Array<String> {
        return __w236a_split(pr, rg, ng, ic, ml, input, -1)
    }
    public func split(input: String, limit: Int64): Array<String> {
        return __w236a_split(pr, rg, ng, ic, ml, input, limit)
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
        let caps = __w236a_find(regex.pr, regex.rg, regex.ng, regex.ic, regex.ml, input, begin)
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
        let caps = __w236a_find(regex.pr, regex.rg, regex.ng, regex.ic, regex.ml, input, offset)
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
            let caps = __w236a_find(regex.pr, regex.rg, regex.ng, regex.ic, regex.ml, input, off)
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
        let caps = __w236a_find(regex.pr, regex.rg, regex.ng, regex.ic, regex.ml, input, begin)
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
