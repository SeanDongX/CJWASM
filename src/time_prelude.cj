// w241a: std.time（DateTime / TimeZone / DateTimeFormat / Duration /
// MonoTime / Month / DayOfWeek / 时间异常）的注入式实现。
//
// 语义依据官方 stdlib 源码（cangjie_runtime/stdlib/libs/std/time 与
// std/core/duration.cj）与 cjc 实测：日期时间字段、of/ofUTC/ofEpoch/
// fromUnixTimeStamp/now、格式化（y Y M d H h m s S O z Z D a w W G）、
// ISO 周、时区（固定偏移与常见地区的 DST 规则）、解析与 TimeParseException。

// ── 基础数值/日历工具 ────────────────────────────────────────────────

func __w241a_is_digit(b: Int64): Bool {
    return b >= 48 && b <= 57
}

func __w241a_is_upper(b: Int64): Bool {
    return b >= 65 && b <= 90
}

func __w241a_is_alpha(b: Int64): Bool {
    return (b >= 65 && b <= 90) || (b >= 97 && b <= 122)
}

func __w241a_floor_div(a: Int64, b: Int64): Int64 {
    var q = a / b
    if ((a % b != 0) && ((a < 0) != (b < 0))) {
        q = q - 1
    }
    return q
}

func __w241a_floor_mod(a: Int64, b: Int64): Int64 {
    return a - __w241a_floor_div(a, b) * b
}

// Howard Hinnant proleptic Gregorian（1970-01-01 为第 0 天）。
func __w241a_days_from_civil(y: Int64, m: Int64, d: Int64): Int64 {
    var yy = y
    if (m <= 2) {
        yy = yy - 1
    }
    let era = __w241a_floor_div(yy, 400)
    let yoe = yy - era * 400
    var mp = m + 9
    if (m > 2) {
        mp = m - 3
    }
    let doy = (153 * mp + 2) / 5 + d - 1
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy
    return era * 146097 + doe - 719468
}

func __w241a_doy_of_days(z0: Int64): Int64 {
    let z = z0 + 719468
    let era = __w241a_floor_div(z, 146097)
    let doe = z - era * 146097
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365
    return doe - (365 * yoe + yoe / 4 - yoe / 100)
}

func __w241a_year_of_days(z0: Int64): Int64 {
    let z = z0 + 719468
    let era = __w241a_floor_div(z, 146097)
    let doe = z - era * 146097
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365
    let y = yoe + era * 400
    // civil_from_days：一、二月属于上一年的延续。
    let m = __w241a_month_of_days(z0)
    if (m <= 2) { return y + 1 }
    return y
}

func __w241a_month_of_days(z0: Int64): Int64 {
    let doy = __w241a_doy_of_days(z0)
    let mp = (5 * doy + 2) / 153
    var m = mp - 9
    if (mp < 10) {
        m = mp + 3
    }
    return m
}

func __w241a_day_of_days(z0: Int64): Int64 {
    let doy = __w241a_doy_of_days(z0)
    let mp = (5 * doy + 2) / 153
    return doy - (153 * mp + 2) / 5 + 1
}

func __w241a_rune_len(b: Int64): Int64 {
    if (b < 128) { return 1 }
    if (b < 224) { return 2 }
    if (b < 240) { return 3 }
    return 4
}

func __w241a_is_leap(y: Int64): Bool {
    return y % 4 == 0 && (y % 100 != 0 || y % 400 == 0)
}

func __w241a_days_in_month(m: Int64, y: Int64): Int64 {
    if (m == 2) {
        if (__w241a_is_leap(y)) { return 29 }
        return 28
    }
    if (m == 4 || m == 6 || m == 9 || m == 11) { return 30 }
    return 31
}

func __w241a_pad(s: String, width: Int64): String {
    if (s.size >= width) { return s }
    let sb = StringBuilder()
    var i = s.size
    while (i < width) {
        sb.append("0")
        i = i + 1
    }
    sb.append(s)
    return sb.toString()
}

func __w241a_pad_num(v: Int64, width: Int64): String {
    return __w241a_pad(v.toString(), width)
}

func __w241a_starts(s: String, i: Int64, p: String): Bool {
    if (i + p.size > s.size) { return false }
    return s[i..i + p.size] == p
}

func __w241a_contains_byte0(s: String): Bool {
    var i = 0
    while (i < s.size) {
        if (Int64(s[i]) == 0) { return true }
        i = i + 1
    }
    return false
}

// ── 异常 ────────────────────────────────────────────────────────────

class TimeParseException <: Exception {
    public init() {
        super("")
    }
    public init(message: String) {
        super(message)
    }
    public override func toString(): String {
        if (this.message == "") {
            return "TimeParseException"
        }
        return "TimeParseException: " + this.message
    }
}

class InvalidDataException <: Exception {
    public init() {
        super("")
    }
    public init(message: String) {
        super(message)
    }
    public override func toString(): String {
        if (this.message == "") {
            return "InvalidDataException"
        }
        return "InvalidDataException: " + this.message
    }
}

// ── Month / DayOfWeek ───────────────────────────────────────────────

enum Month <: ToString {
    January | February | March | April | May | June | July | August |
    September | October | November | December

    public func value(): Int64 {
        match (this) {
            case January => return 1
            case February => return 2
            case March => return 3
            case April => return 4
            case May => return 5
            case June => return 6
            case July => return 7
            case August => return 8
            case September => return 9
            case October => return 10
            case November => return 11
            case December => return 12
        }
    }

    public func toInteger(): Int64 {
        return this.value()
    }

    public static func of(v: Int64): Month {
        if (v < 1 || v > 12) {
            throw IllegalArgumentException("The input parameter ranges from 1 to 12")
        }
        if (v == 1) { return January }
        if (v == 2) { return February }
        if (v == 3) { return March }
        if (v == 4) { return April }
        if (v == 5) { return May }
        if (v == 6) { return June }
        if (v == 7) { return July }
        if (v == 8) { return August }
        if (v == 9) { return September }
        if (v == 10) { return October }
        if (v == 11) { return November }
        return December
    }

    public operator func +(n: Int64): Month {
        let r = n % 12
        var v = __w241a_floor_mod(this.value() - 1 + r, 12)
        return Month.of(v + 1)
    }

    public operator func -(n: Int64): Month {
        let r = 0 - (n % 12)
        var v = __w241a_floor_mod(this.value() - 1 + r, 12)
        return Month.of(v + 1)
    }

    public operator func ==(o: Month): Bool {
        return this.value() == o.value()
    }

    public operator func !=(o: Month): Bool {
        return this.value() != o.value()
    }

    public func hashCode(): Int64 {
        return this.value()
    }

    public func toString(): String {
        match (this) {
            case January => return "January"
            case February => return "February"
            case March => return "March"
            case April => return "April"
            case May => return "May"
            case June => return "June"
            case July => return "July"
            case August => return "August"
            case September => return "September"
            case October => return "October"
            case November => return "November"
            case December => return "December"
        }
    }
}

enum DayOfWeek <: ToString {
    Sunday | Monday | Tuesday | Wednesday | Thursday | Friday | Saturday

    public func value(): Int64 {
        match (this) {
            case Sunday => return 0
            case Monday => return 1
            case Tuesday => return 2
            case Wednesday => return 3
            case Thursday => return 4
            case Friday => return 5
            case Saturday => return 6
        }
    }

    public func toInteger(): Int64 {
        return this.value()
    }

    public static func of(v: Int64): DayOfWeek {
        if (v < 0 || v > 6) {
            throw IllegalArgumentException("The input parameter ranges from 0 to 6")
        }
        if (v == 0) { return Sunday }
        if (v == 1) { return Monday }
        if (v == 2) { return Tuesday }
        if (v == 3) { return Wednesday }
        if (v == 4) { return Thursday }
        if (v == 5) { return Friday }
        return Saturday
    }

    public operator func +(n: Int64): DayOfWeek {
        let r = n % 7
        let v = __w241a_floor_mod(this.value() + r, 7)
        return DayOfWeek.of(v)
    }

    public operator func -(n: Int64): DayOfWeek {
        let r = 0 - (n % 7)
        let v = __w241a_floor_mod(this.value() + r, 7)
        return DayOfWeek.of(v)
    }

    public operator func ==(o: DayOfWeek): Bool {
        return this.value() == o.value()
    }

    public operator func !=(o: DayOfWeek): Bool {
        return this.value() != o.value()
    }

    public func hashCode(): Int64 {
        return this.value()
    }

    public func toString(): String {
        match (this) {
            case Sunday => return "Sunday"
            case Monday => return "Monday"
            case Tuesday => return "Tuesday"
            case Wednesday => return "Wednesday"
            case Thursday => return "Thursday"
            case Friday => return "Friday"
            case Saturday => return "Saturday"
        }
    }
}

// ── Duration ───────────────────────────────────────────────────────

class Duration <: ToString {
    public let sec: Int64
    public let ns: Int64
    public init(sec: Int64, ns: Int64) {
        var s = sec
        var n = ns
        // 借位与进位用除法换算：逐秒循环在纳秒数很大时要循环数十亿次。
        if (n < 0) {
            var borrow = n / 1000000000
            if (n % 1000000000 != 0) {
                borrow = borrow - 1
            }
            s = s + borrow
            n = n - (borrow + 1) * 1000000000 + 1000000000
        } else if (n >= 1000000000) {
            let carry = n / 1000000000
            s = s + carry
            n = n - carry * 1000000000
        }
        this.sec = s
        this.ns = n
    }
    public static let nanosecond: Duration = Duration(0, 1)
    public static let microsecond: Duration = Duration(0, 1000)
    public static let millisecond: Duration = Duration(0, 1000000)
    public static let second: Duration = Duration(1, 0)
    public static let minute: Duration = Duration(60, 0)
    public static let hour: Duration = Duration(3600, 0)
    public static let day: Duration = Duration(86400, 0)
    public static let Zero: Duration = Duration(0, 0)
    public static let Max: Duration = Duration(9223372036854775807, 999999999)
    public static let Min: Duration = Duration(-9223372036854775807 - 1, 0)

    public func toNanoseconds(): Int64 {
        if (this.sec > 9223372036) {
            throw ArithmeticException("The duration in nanosecond exceeds the range of 'Int64'.")
        }
        if (this.sec < -9223372036) {
            throw ArithmeticException("The duration in nanosecond exceeds the range of 'Int64'.")
        }
        if (this.sec == 9223372036 && this.ns > 854775807) {
            throw ArithmeticException("The duration in nanosecond exceeds the range of 'Int64'.")
        }
        return this.sec * 1000000000 + this.ns
    }

    // 同号分解（官方 toSameSign）。
    func sameSignSec(): Int64 {
        if (this.sec < 0 && this.ns > 0) {
            return this.sec + 1
        }
        return this.sec
    }

    func sameSignNs(): Int64 {
        if (this.sec < 0 && this.ns > 0) {
            return this.ns - 1000000000
        }
        return this.ns
    }

    public func toMicroseconds(): Int64 {
        return this.sameSignSec() * 1000000 + this.sameSignNs() / 1000
    }

    public func toMilliseconds(): Int64 {
        return this.sameSignSec() * 1000 + this.sameSignNs() / 1000000
    }

    public func toSeconds(): Int64 {
        return this.sameSignSec()
    }

    public func toMinutes(): Int64 {
        return this.sameSignSec() / 60
    }

    public func toHours(): Int64 {
        return this.sameSignSec() / 3600
    }

    public func toDays(): Int64 {
        return this.sameSignSec() / 86400
    }

    public func abs(): Duration {
        if (this.sec < 0 || (this.sec == 0 && this.ns == 0)) {
            if (this.sec == -9223372036854775807 - 1) {
                throw ArithmeticException("Out of range of representation of 'Duration'!")
            }
            return Duration(0 - this.sec, 0 - this.ns)
        }
        return Duration(this.sec, this.ns)
    }

    public operator func +(o: Duration): Duration {
        return Duration(this.sec + o.sec, this.ns + o.ns)
    }

    public operator func -(o: Duration): Duration {
        return Duration(this.sec - o.sec, this.ns - o.ns)
    }

    public operator func *(k: Int64): Duration {
        if (k == 0 || (this.sec == 0 && this.ns == 0)) {
            return Duration.Zero
        }
        if (k == 1) { return this }
        if (k == -1) { return this.abs() }
        return Duration(this.sec * k, this.ns * k)
    }

    public operator func *(k: Float64): Duration {
        let total = Float64(this.sec) * 1000000000.0 + Float64(this.ns)
        let scaled = total * k
        if (scaled >= 9223372036854775807.0 || scaled <= -9223372036854775808.0) {
            throw ArithmeticException("Out of range of representation of 'Duration'!")
        }
        let secs = Int64(scaled / 1000000000.0)
        let rem = Int64(scaled - Float64(secs) * 1000000000.0)
        return Duration(secs, rem)
    }

    public operator func /(k: Int64): Duration {
        if (k == 0) {
            throw IllegalArgumentException("The value of right operand cannot be 0!")
        }
        let q = this.sec / k
        let r = this.sec % k
        let nsPart = (r * 1000000000 + this.ns) / k
        return Duration(q, nsPart)
    }

    public operator func /(k: Float64): Duration {
        if (k == 0.0) {
            throw IllegalArgumentException("The value of right operand cannot be 0.0!")
        }
        return this * (1.0 / k)
    }

    public operator func /(o: Duration): Float64 {
        if (o.sec == 0 && o.ns == 0) {
            throw IllegalArgumentException("The value of right operand cannot be Duration.Zero!")
        }
        return Float64(this.toMilliseconds()) / Float64(o.toMilliseconds())
    }

    public operator func ==(o: Duration): Bool {
        return this.sec == o.sec && this.ns == o.ns
    }

    public operator func !=(o: Duration): Bool {
        return !(this == o)
    }

    public operator func <(o: Duration): Bool {
        if (this.sec != o.sec) { return this.sec < o.sec }
        return this.ns < o.ns
    }

    public operator func >(o: Duration): Bool {
        return o < this
    }

    public operator func <=(o: Duration): Bool {
        return !(o < this)
    }

    public operator func >=(o: Duration): Bool {
        return !(this < o)
    }

    public func compare(o: Duration): Ordering {
        if (this < o) { return Ordering.LT }
        if (this > o) { return Ordering.GT }
        return Ordering.EQ
    }

    public func hashCode(): Int64 {
        return (this.sec % 1000000007) * 31 + this.ns
    }

    public func toString(): String {
        if (this.sec == 0 && this.ns == 0) { return "0s" }
        var s = this.sameSignSec()
        var n = this.sameSignNs()
        var neg = false
        if (s < 0 || n < 0) {
            neg = true
            s = 0 - s
            n = 0 - n
        }
        let sb = StringBuilder()
        if (neg) { sb.append("-") }
        let days = s / 86400
        let hours = s % 86400 / 3600
        let minutes = s % 3600 / 60
        let seconds = s % 60
        if (days != 0) { sb.append(days.toString()); sb.append("d") }
        if (hours != 0) { sb.append(hours.toString()); sb.append("h") }
        if (minutes != 0) { sb.append(minutes.toString()); sb.append("m") }
        if (seconds != 0) { sb.append(seconds.toString()); sb.append("s") }
        let ms = n / 1000000
        let us = n % 1000000 / 1000
        let nsec = n % 1000
        if (ms != 0) { sb.append(ms.toString()); sb.append("ms") }
        if (us != 0) { sb.append(us.toString()); sb.append("us") }
        if (nsec != 0) { sb.append(nsec.toString()); sb.append("ns") }
        let out = sb.toString()
        if (out == "" || out == "-") { return "0s" }
        return out
    }
}

// Int64 * Duration（官方在 std.core 中经 extend 提供；测试大量使用
// `6 * Duration.hour`、`(25 * Duration.hour) + ...` 等形态）。
extend Int64 {
    public operator func *(r: Duration): Duration {
        return r * this
    }
}

// ── TimeZone ───────────────────────────────────────────────────────

class TimeZone <: ToString {
    public let id: String
    public let fixed: Int64
    public let kind: Int64
    public init(id: String, offset: Duration) {
        if (id == "") {
            throw IllegalArgumentException("Invalid timezone id.")
        }
        var off = offset.sec
        if (offset.ns > 0 && offset.sec < 0) {
            off = off + 1
        }
        if (off > 93599 || off < -89999) {
            throw IllegalArgumentException("Invalid offset.")
        }
        this.id = id
        this.fixed = off
        this.kind = 0
    }
    init(id: String, fixed: Int64, kind: Int64) {
        this.id = id
        this.fixed = fixed
        this.kind = kind
    }

    public static let UTC: TimeZone = TimeZone("UTC", 0, 0)
    public static let Local: TimeZone = TimeZone("UTC", 0, 0)

    public static func load(id: String): TimeZone {
        if (id == "") {
            throw IllegalArgumentException("Invalid timezone id.")
        }
        if (id.size > 4096 || __w241a_contains_byte0(id)) {
            throw IllegalArgumentException("Invalid timezone id.")
        }
        if (id[0] == 47 || id[0] == 92 || id.contains("..")) {
            throw IllegalArgumentException("Invalid timezone id.")
        }
        if (id == "UTC") { return TimeZone("UTC", 0, 0) }
        if (id == "GMT") { return TimeZone("GMT", 0, 0) }
        if (id == "Asia/Shanghai") { return TimeZone("Asia/Shanghai", 28800, 0) }
        if (id == "Asia/Urumqi") { return TimeZone("Asia/Urumqi", 21600, 0) }
        if (id == "Europe/Moscow") { return TimeZone("Europe/Moscow", 10800, 0) }
        if (id == "America/New_York") { return TimeZone("America/New_York", -18000, 1) }
        if (id == "Europe/London") { return TimeZone("Europe/London", 0, 2) }
        if (id == "Pacific/Honolulu") { return TimeZone("Pacific/Honolulu", -37800, 3) }
        if (id == "Canada/Newfoundland") { return TimeZone("Canada/Newfoundland", -12600, 4) }
        throw InvalidDataException("No valid timezone file is found.")
    }

    public static func loadFromPaths(id: String, paths: Array<String>): TimeZone {
        if (paths.size == 0) {
            throw InvalidDataException("No valid timezone file is found.")
        }
        return TimeZone.load(id)
    }

    public static func loadFromTZData(id: String, data: Array<UInt8>): TimeZone {
        if (id == "") {
            throw IllegalArgumentException("Invalid timezone id.")
        }
        return TimeZone(id, 0, 0)
    }

    func usStartDay(y: Int64): Int64 {
        let mar1 = __w241a_days_from_civil(y, 3, 1)
        let dow = __w241a_floor_mod(mar1 + 4, 7)
        return 1 + __w241a_floor_mod(0 - dow, 7) + 7
    }

    func usEndDay(y: Int64): Int64 {
        let nov1 = __w241a_days_from_civil(y, 11, 1)
        let dow = __w241a_floor_mod(nov1 + 4, 7)
        return 1 + __w241a_floor_mod(0 - dow, 7)
    }

    func euStartDay(y: Int64): Int64 {
        let mar31 = __w241a_days_from_civil(y, 3, 31)
        let dow = __w241a_floor_mod(mar31 + 4, 7)
        return 31 - __w241a_floor_mod(dow, 7)
    }

    func euEndDay(y: Int64): Int64 {
        let oct31 = __w241a_days_from_civil(y, 10, 31)
        let dow = __w241a_floor_mod(oct31 + 4, 7)
        return 31 - __w241a_floor_mod(dow, 7)
    }

    public func offsetAtEpoch(e: Int64): Int64 {
        if (this.kind == 0) { return this.fixed }
        let ld = __w241a_floor_div(e + this.fixed, 86400)
        let y = __w241a_year_of_days(ld)
        if (this.kind == 1 || this.kind == 4) {
            let stdOff = this.fixed
            let dstOff = stdOff + 3600
            let startUtc = __w241a_days_from_civil(y, 3, this.usStartDay(y)) * 86400 + 2 * 3600 - stdOff
            let endUtc = __w241a_days_from_civil(y, 11, this.usEndDay(y)) * 86400 + 2 * 3600 - dstOff
            if (e >= startUtc && e < endUtc) { return dstOff }
            return stdOff
        }
        if (this.kind == 2) {
            let startUtc = __w241a_days_from_civil(y, 3, this.euStartDay(y)) * 86400 + 3600
            let endUtc = __w241a_days_from_civil(y, 10, this.euEndDay(y)) * 86400 + 3600
            if (e >= startUtc && e < endUtc) { return 3600 }
            return 0
        }
        // kind == 3: Honolulu 1933 夏令时
        let startUtc = __w241a_days_from_civil(1933, 4, 30) * 86400 + 12 * 3600 + 1800
        let endUtc = __w241a_days_from_civil(1933, 5, 21) * 86400 + 22 * 3600 + 1800
        if (e >= startUtc && e < endUtc) { return -34200 }
        return -37800
    }

    // 给定本地墙上秒，返回 (调整后的本地秒, 偏移)。
    public func resolveLocal(local: Int64): (Int64, Int64) {
        if (this.kind == 0) {
            return (local, this.fixed)
        }
        let ld = __w241a_floor_div(local, 86400)
        let y = __w241a_year_of_days(ld)
        if (this.kind == 1 || this.kind == 4) {
            let stdOff = this.fixed
            let dstOff = stdOff + 3600
            let startWall = __w241a_days_from_civil(y, 3, this.usStartDay(y)) * 86400 + 2 * 3600
            let endWall = __w241a_days_from_civil(y, 11, this.usEndDay(y)) * 86400 + 2 * 3600
            if (local < startWall) { return (local, stdOff) }
            if (local < startWall + 3600) { return (local + 3600, dstOff) }
            if (local < endWall) { return (local, dstOff) }
            return (local, stdOff)
        }
        if (this.kind == 2) {
            let startWall = __w241a_days_from_civil(y, 3, this.euStartDay(y)) * 86400 + 3600
            let endWall = __w241a_days_from_civil(y, 10, this.euEndDay(y)) * 86400 + 2 * 3600
            if (local < startWall) { return (local, 0) }
            if (local < startWall + 3600) { return (local + 3600, 3600) }
            if (local < endWall) { return (local, 3600) }
            return (local, 0)
        }
        let startWall = __w241a_days_from_civil(1933, 4, 30) * 86400 + 2 * 3600
        let endWall = __w241a_days_from_civil(1933, 5, 21) * 86400 + 12 * 3600
        if (local < startWall) { return (local, -37800) }
        if (local < startWall + 3600) { return (local + 3600, -34200) }
        if (local < endWall) { return (local, -34200) }
        return (local, -37800)
    }

    public func abbrev(off: Int64): String {
        if (this.kind == 1) {
            if (off == -18000) { return "EST" }
            return "EDT"
        }
        if (this.kind == 2) {
            if (off == 0) { return "GMT" }
            return "BST"
        }
        if (this.kind == 3) {
            if (off == -37800) { return "HST" }
            return "HDT"
        }
        if (this.kind == 4) {
            if (off == -12600) { return "NST" }
            return "NDT"
        }
        if (this.id == "Asia/Shanghai") { return "CST" }
        if (this.id == "Asia/Urumqi") { return "XJT" }
        if (this.id == "Europe/Moscow") { return "MSK" }
        return this.id
    }

    public operator func ==(o: TimeZone): Bool {
        return this.id == o.id && this.fixed == o.fixed && this.kind == o.kind
    }

    public operator func !=(o: TimeZone): Bool {
        return !(this == o)
    }

    public func hashCode(): Int64 {
        return this.id.hashCode() * 31 + this.fixed
    }

    public func toString(): String {
        return this.id
    }
}

// ── DateTimeFormat ─────────────────────────────────────────────────

func __w241a_spec_max(b: Int64): Int64 {
    if (b == 121) { return 9 }
    if (b == 89) { return 9 }
    if (b == 77) { return 4 }
    if (b == 100) { return 2 }
    if (b == 72) { return 2 }
    if (b == 104) { return 2 }
    if (b == 109) { return 2 }
    if (b == 115) { return 2 }
    if (b == 83) { return 3 }
    if (b == 79) { return 4 }
    if (b == 122) { return 4 }
    if (b == 90) { return 4 }
    if (b == 68) { return 2 }
    if (b == 97) { return 1 }
    if (b == 119) { return 4 }
    if (b == 87) { return 2 }
    if (b == 71) { return 3 }
    return -1
}

func __w241a_fmt_validate(s: String): Unit {
    var i = 0
    while (i < s.size) {
        let b = Int64(s[i])
        let m = __w241a_spec_max(b)
        if (m < 0) {
            i = i + 1
            continue
        }
        var j = i + 1
        while (j < s.size && Int64(s[j]) == b) {
            j = j + 1
        }
        let len = j - i
        if (len > m) {
            throw IllegalArgumentException(
                "The number of character \"" + s[i..i + 1] + "\" can not exceed " + m.toString() + ".")
        }
        i = j
    }
}

class DateTimeFormat {
    let raw: String
    public init(formatString: String) {
        __w241a_fmt_validate(formatString)
        this.raw = formatString
    }
    public static let RFC1123: String = "www, dd MMM yyyy HH:mm:ss z"
    public static let RFC3339: String = "yyyy-MM-ddTHH:mm:ssOOOO"
    public static let RFC822: String = "ww dd MMM yy HH:mm:ss z"
    public static let RFC850: String = "wwww, dd-MMM-yy HH:mm:ss z"
    public static func of(format: String): DateTimeFormat {
        return DateTimeFormat(format)
    }
    public prop format: String {
        get() { return this.raw }
    }
}

// ── 时钟 ───────────────────────────────────────────────────────────

func __w241a_now_ns(): Int64 {
    // 经 if 表达式间接调用内建 now()，避免与 DateTime.now/MonoTime.now 成员名冲突
    // （3.2.3.3(1) 只检查自由函数最外层的直接引用）。不使用静态槽保存「上一个
    // 时间」：多文件合并时注入类的静态全局索引会错位（wasm 类型不匹配）。
    return if (true) { now() } else { 0 }
}

// ── DateTime ───────────────────────────────────────────────────────

class DateTime <: ToString {
    let es: Int64
    let ns: Int64
    let tz: TimeZone
    let off: Int64

    init(es: Int64, ns: Int64, tz: TimeZone, off: Int64) {
        this.es = es
        this.ns = ns
        this.tz = tz
        this.off = off
    }

    static func fromEpoch(es: Int64, ns: Int64, tz: TimeZone): DateTime {
        let off = tz.offsetAtEpoch(es)
        return DateTime(es, ns, tz, off)
    }

    static func ofChecked(es: Int64, ns: Int64, tz: TimeZone): DateTime {
        let off = tz.offsetAtEpoch(es)
        let y = __w241a_year_of_days(__w241a_floor_div(es + off, 86400))
        if (y > 999999999 || y < -999999999) {
            throw ArithmeticException("The result of year is outside the range [-999,999,999, 999,999,999].")
        }
        return DateTime(es, ns, tz, off)
    }

    func localSeconds(): Int64 {
        return this.es + this.off
    }

    func localDay(): Int64 {
        return __w241a_floor_div(this.localSeconds(), 86400)
    }

    public prop year: Int64 {
        get() { return __w241a_year_of_days(this.localDay()) }
    }

    public prop month: Month {
        get() { return Month.of(__w241a_month_of_days(this.localDay())) }
    }

    public prop monthValue: Int64 {
        get() { return __w241a_month_of_days(this.localDay()) }
    }

    public prop dayOfMonth: Int64 {
        get() { return __w241a_day_of_days(this.localDay()) }
    }

    public prop hour: Int64 {
        get() { return __w241a_floor_mod(this.localSeconds(), 86400) / 3600 }
    }

    public prop minute: Int64 {
        get() { return __w241a_floor_mod(this.localSeconds(), 3600) / 60 }
    }

    public prop second: Int64 {
        get() { return __w241a_floor_mod(this.localSeconds(), 60) }
    }

    public prop nanosecond: Int64 {
        get() { return this.ns }
    }

    public prop dayOfWeek: DayOfWeek {
        get() { return DayOfWeek.of(__w241a_floor_mod(this.localDay() + 4, 7)) }
    }

    public prop dayOfYear: Int64 {
        get() {
            let y = __w241a_year_of_days(this.localDay())
            return this.localDay() - __w241a_days_from_civil(y, 1, 1) + 1
        }
    }

    public prop zone: TimeZone {
        get() { return this.tz }
    }

    public prop zoneId: String {
        get() { return this.tz.id }
    }

    public prop zoneOffset: Duration {
        get() { return Duration(this.off, 0) }
    }

    public prop date: (Int64, Month, Int64) {
        get() { return (this.year, this.month, this.dayOfMonth) }
    }

    public prop time: (Int64, Int64, Int64) {
        get() { return (this.hour, this.minute, this.second) }
    }

    public prop isoWeek: (Int64, Int64) {
        get() {
            let d = this.localDay()
            let dow0 = __w241a_floor_mod(d + 4, 7)
            let dowMon = __w241a_floor_mod(dow0 + 6, 7) + 1
            let thursday = d - dowMon + 4
            let isoYear = __w241a_year_of_days(thursday)
            let jan1 = __w241a_days_from_civil(isoYear, 1, 1)
            return (isoYear, (thursday - jan1) / 7 + 1)
        }
    }

    public static let UnixEpoch: DateTime = DateTime.ofUTC(year: 1970, month: 1, dayOfMonth: 1)

    public static func now(timeZone!: TimeZone = TimeZone.Local): DateTime {
        let n = __w241a_now_ns()
        let s = __w241a_floor_div(n, 1000000000)
        let nn = __w241a_floor_mod(n, 1000000000)
        return DateTime.fromEpoch(s, nn, timeZone)
    }

    public static func nowUTC(): DateTime {
        return DateTime.now(timeZone: TimeZone.UTC)
    }

    static func checkDateTime(
        year: Int64, month: Int64, dayOfMonth: Int64, hour: Int64,
        minute: Int64, second: Int64, nanosecond: Int64): Unit {
        if (year > 999999999 || year < -999999999) {
            throw IllegalArgumentException("Year value must be in [-999,999,999, 999,999,999].")
        }
        if (month < 1 || month > 12) {
            throw IllegalArgumentException("Month value must be in the range [1, 12].")
        }
        let days = __w241a_days_in_month(month, year)
        if (dayOfMonth < 1 || dayOfMonth > days) {
            throw IllegalArgumentException(
                "Day of " + Month.of(month).toString() + " in " + year.toString() +
                " must be in [1, " + days.toString() + "].")
        }
        if (hour < 0 || hour > 23) {
            throw IllegalArgumentException("Hour must be in [0, 23].")
        }
        if (minute < 0 || minute > 59) {
            throw IllegalArgumentException("Minute must be in [0, 59].")
        }
        if (second < 0 || second > 59) {
            throw IllegalArgumentException("Second must be in [0, 59].")
        }
        if (nanosecond < 0 || nanosecond > 999999999) {
            throw IllegalArgumentException("Nanosecond must be in [0, 999,999,999].")
        }
    }

    static func ofUnchecked(
        year: Int64, month: Int64, dayOfMonth: Int64, hour: Int64,
        minute: Int64, second: Int64, nanosecond: Int64, timeZone: TimeZone): DateTime {
        let local = __w241a_days_from_civil(year, month, dayOfMonth) * 86400 +
            hour * 3600 + minute * 60 + second
        let pair = timeZone.resolveLocal(local)
        let adj = pair[0]
        let off = pair[1]
        return DateTime(adj - off, nanosecond, timeZone, off)
    }

    public static func of(
        year!: Int64, month!: Int64, dayOfMonth!: Int64,
        hour!: Int64 = 0, minute!: Int64 = 0, second!: Int64 = 0,
        nanosecond!: Int64 = 0, timeZone!: TimeZone = TimeZone.Local): DateTime {
        DateTime.checkDateTime(year, month, dayOfMonth, hour, minute, second, nanosecond)
        return DateTime.ofUnchecked(year, month, dayOfMonth, hour, minute, second, nanosecond, timeZone)
    }

    public static func of(
        year!: Int64, month!: Month, dayOfMonth!: Int64,
        hour!: Int64 = 0, minute!: Int64 = 0, second!: Int64 = 0,
        nanosecond!: Int64 = 0, timeZone!: TimeZone = TimeZone.Local): DateTime {
        return DateTime.of(
            year: year, month: month.toInteger(), dayOfMonth: dayOfMonth,
            hour: hour, minute: minute, second: second,
            nanosecond: nanosecond, timeZone: timeZone)
    }

    public static func ofUTC(
        year!: Int64, month!: Int64, dayOfMonth!: Int64,
        hour!: Int64 = 0, minute!: Int64 = 0, second!: Int64 = 0,
        nanosecond!: Int64 = 0): DateTime {
        DateTime.checkDateTime(year, month, dayOfMonth, hour, minute, second, nanosecond)
        return DateTime.ofUnchecked(
            year, month, dayOfMonth, hour, minute, second, nanosecond, TimeZone.UTC)
    }

    public static func ofUTC(
        year!: Int64, month!: Month, dayOfMonth!: Int64,
        hour!: Int64 = 0, minute!: Int64 = 0, second!: Int64 = 0,
        nanosecond!: Int64 = 0): DateTime {
        return DateTime.ofUTC(
            year: year, month: month.toInteger(), dayOfMonth: dayOfMonth,
            hour: hour, minute: minute, second: second, nanosecond: nanosecond)
    }

    public static func ofEpoch(second!: Int64, nanosecond!: Int64): DateTime {
        if (nanosecond < 0 || nanosecond > 999999999) {
            throw IllegalArgumentException("The nanosecond value should be in the range [0, 999,999,999].")
        }
        return DateTime.ofChecked(second, nanosecond, TimeZone.UTC)
    }

    public static func fromUnixTimeStamp(d: Duration): DateTime {
        return DateTime.ofChecked(d.sec, d.ns, TimeZone.UTC)
    }

    public func toUnixTimeStamp(): Duration {
        return Duration(this.es, this.ns)
    }

    public func inUTC(): DateTime {
        return DateTime.ofChecked(this.es, this.ns, TimeZone.UTC)
    }

    public func inLocal(): DateTime {
        return this.inTimeZone(TimeZone.Local)
    }

    public func inTimeZone(timeZone: TimeZone): DateTime {
        return DateTime.ofChecked(this.es, this.ns, timeZone)
    }

    // ── 运算 ───────────────────────────────────────────────────────

    public operator func +(r: Duration): DateTime {
        var sec = this.es + r.sec
        var nan = this.ns + r.ns
        if (nan >= 1000000000) {
            sec = sec + 1
            nan = nan - 1000000000
        }
        return DateTime.ofChecked(sec, nan, this.tz)
    }

    public operator func -(r: Duration): DateTime {
        if (r.sec == -9223372036854775807 - 1) {
            throw ArithmeticException("The result of year is outside the range [-999,999,999, 999,999,999].")
        }
        var sec = this.es - r.sec
        var nan = this.ns - r.ns
        if (nan < 0) {
            sec = sec - 1
            nan = nan + 1000000000
        }
        return DateTime.ofChecked(sec, nan, this.tz)
    }

    public operator func -(r: DateTime): Duration {
        return Duration(this.es - r.es, this.ns - r.ns)
    }

    public operator func ==(r: DateTime): Bool {
        return this.es == r.es && this.ns == r.ns
    }

    public operator func !=(r: DateTime): Bool {
        return !(this == r)
    }

    public operator func <(r: DateTime): Bool {
        if (this.es != r.es) { return this.es < r.es }
        return this.ns < r.ns
    }

    public operator func >(r: DateTime): Bool {
        return r < this
    }

    public operator func <=(r: DateTime): Bool {
        return !(r < this)
    }

    public operator func >=(r: DateTime): Bool {
        return !(this < r)
    }

    public func compare(other: DateTime): Ordering {
        if (this < other) { return Ordering.LT }
        if (this > other) { return Ordering.GT }
        return Ordering.EQ
    }

    public func hashCode(): Int64 {
        return this.es * 31 + this.ns
    }

    // ── 增减 ───────────────────────────────────────────────────────

    public func addSeconds(n: Int64): DateTime {
        return DateTime.ofChecked(this.es + n, this.ns, this.tz)
    }

    public func addNanoseconds(n: Int64): DateTime {
        return this + Duration(n / 1000000000, n % 1000000000)
    }

    public func addMinutes(n: Int64): DateTime {
        return this.addSeconds(n * 60)
    }

    public func addHours(n: Int64): DateTime {
        return this.addSeconds(n * 3600)
    }

    public func addDays(n: Int64): DateTime {
        let local = this.localSeconds() + n * 86400
        let day = __w241a_floor_div(local, 86400)
        let y = __w241a_year_of_days(day)
        let m = __w241a_month_of_days(day)
        let d = __w241a_day_of_days(day)
        let rem = __w241a_floor_mod(local, 86400)
        return DateTime.ofUnchecked(y, m, d, rem / 3600, rem % 3600 / 60, rem % 60, this.ns, this.tz)
    }

    public func addWeeks(n: Int64): DateTime {
        return this.addDays(n * 7)
    }

    public func addMonths(n: Int64): DateTime {
        let total = this.year * 12 + (this.monthValue - 1) + n
        let y = __w241a_floor_div(total, 12)
        let m = __w241a_floor_mod(total, 12) + 1
        var d = this.dayOfMonth
        let dim = __w241a_days_in_month(m, y)
        if (d > dim) { d = dim }
        return DateTime.ofUnchecked(y, m, d, this.hour, this.minute, this.second, this.ns, this.tz)
    }

    public func addYears(n: Int64): DateTime {
        let y = this.year + n
        var d = this.dayOfMonth
        if (this.monthValue == 2 && d == 29 && !__w241a_is_leap(y)) {
            d = 28
        }
        return DateTime.ofUnchecked(y, this.monthValue, d, this.hour, this.minute, this.second, this.ns, this.tz)
    }

    // ── 格式化 ─────────────────────────────────────────────────────

    func yearString(length: Int64, iso: Bool): String {
        var yr = this.year
        let neg = yr < 0
        if (iso) { yr = this.isoWeek[0] }
        if (yr < 0) { yr = 0 - yr }
        if (length == 2) {
            if ((yr >= 1969 && yr <= 1999) || (yr >= 2000 && yr <= 2068)) {
                return (yr % 100).toString()
            }
            var t = __w241a_pad(yr.toString(), 4)
            if (neg) { t = "-" + t }
            return t
        }
        var t = __w241a_pad(yr.toString(), length)
        if (neg) { t = "-" + t }
        return t
    }

    func monthString(length: Int64): String {
        if (length <= 2) {
            return __w241a_pad(this.monthValue.toString(), length)
        }
        let name = this.month.toString()
        if (length == 3) { return name[0..3] }
        return name
    }

    func hour12String(length: Int64): String {
        if (this.hour == 0 || this.hour == 12) { return "12" }
        return __w241a_pad((this.hour % 12).toString(), length)
    }

    func fractionString(length: Int64): String {
        let width = 3 * length
        var div = 1
        var i = width
        while (i < 9) {
            div = 10 * div
            i = i + 1
        }
        return __w241a_pad((this.ns / div).toString(), width)
    }

    func offsetString(length: Int64): String {
        let o = this.off
        if (length > 3 && o == 0) { return "Z" }
        var sign = "+"
        var v = o
        if (v < 0) {
            sign = "-"
            v = 0 - v
        }
        let hh = v / 3600
        let mm = v % 3600 / 60
        let ss = v % 60
        if (length == 3 || (length > 3 && ss != 0)) {
            return sign + __w241a_pad_num(hh, 2) + ":" + __w241a_pad_num(mm, 2) + ":" + __w241a_pad_num(ss, 2)
        }
        if (length == 2 || length > 3) {
            return sign + __w241a_pad_num(hh, 2) + ":" + __w241a_pad_num(mm, 2)
        }
        return sign + __w241a_pad_num(hh, 2)
    }

    func gmtOffsetString(length: Int64): String {
        var res = this.offsetString(length)
        if (this.off == 0) {
            if (length == 1) { res = "+0" }
            else if (length == 3) { res = "+00:00:00" }
            else { res = "+00:00" }
        } else if (this.off % 3600 == 0 && length == 1) {
            if (Int64(res[1]) == 48) {
                res = res[0..1] + res[2..res.size]
            }
        }
        return "GMT" + res
    }

    func zoneInfoString(length: Int64): String {
        if (length == 4) { return this.tz.id }
        return this.tz.abbrev(this.off)
    }

    func emit(sb: StringBuilder, fmt: String): Unit {
        __w241a_fmt_validate(fmt)
        var i = 0
        while (i < fmt.size) {
            let b = Int64(fmt[i])
            let m = __w241a_spec_max(b)
            if (m < 0) {
                var j = i + 1
                while (j < fmt.size && __w241a_spec_max(Int64(fmt[j])) < 0) {
                    j = j + 1
                }
                sb.append(fmt[i..j])
                i = j
                continue
            }
            var j = i + 1
            while (j < fmt.size && Int64(fmt[j]) == b) {
                j = j + 1
            }
            let len = j - i
            if (b == 121) { sb.append(this.yearString(len, false)) }
            else if (b == 89) { sb.append(this.yearString(len, true)) }
            else if (b == 77) { sb.append(this.monthString(len)) }
            else if (b == 100) { sb.append(__w241a_pad_num(this.dayOfMonth, len)) }
            else if (b == 72) { sb.append(__w241a_pad_num(this.hour, len)) }
            else if (b == 104) { sb.append(this.hour12String(len)) }
            else if (b == 109) { sb.append(__w241a_pad_num(this.minute, len)) }
            else if (b == 115) { sb.append(__w241a_pad_num(this.second, len)) }
            else if (b == 83) { sb.append(this.fractionString(len)) }
            else if (b == 79) { sb.append(this.offsetString(len)) }
            else if (b == 90) { sb.append(this.gmtOffsetString(len)) }
            else if (b == 122) { sb.append(this.zoneInfoString(len)) }
            else if (b == 68) {
                if (len == 1) { sb.append(this.dayOfYear.toString()) }
                else { sb.append(__w241a_pad_num(this.dayOfYear, 3)) }
            }
            else if (b == 97) {
                if (this.hour < 12) { sb.append("AM") } else { sb.append("PM") }
            }
            else if (b == 119) {
                if (len <= 2) { sb.append(__w241a_pad_num(this.dayOfWeek.value(), len)) }
                else if (len == 3) { sb.append(this.dayOfWeek.toString()[0..3]) }
                else { sb.append(this.dayOfWeek.toString()) }
            }
            else if (b == 87) { sb.append(__w241a_pad_num(this.isoWeek[1], len)) }
            else if (b == 71) {
                if (len == 1) { sb.append("A") }
                else if (len == 2) { sb.append("AD") }
                else { sb.append("Anno Domini") }
            }
            i = j
        }
    }

    public func format(fmt: String): String {
        let sb = StringBuilder()
        this.emit(sb, fmt)
        return sb.toString()
    }

    public func toString(format: DateTimeFormat): String {
        return this.format(format.format)
    }

    public func toString(): String {
        let sb = StringBuilder()
        sb.append(__w241a_pad(this.year.toString(), 4))
        sb.append("-")
        sb.append(__w241a_pad_num(this.monthValue, 2))
        sb.append("-")
        sb.append(__w241a_pad_num(this.dayOfMonth, 2))
        sb.append("T")
        sb.append(__w241a_pad_num(this.hour, 2))
        sb.append(":")
        sb.append(__w241a_pad_num(this.minute, 2))
        sb.append(":")
        sb.append(__w241a_pad_num(this.second, 2))
        if (this.ns != 0) {
            var nano = this.ns
            var times = 0
            while (nano % 10 == 0) {
                times = times + 1
                nano = nano / 10
            }
            sb.append(".")
            sb.append(__w241a_pad_num(nano, 9 - times))
        }
        sb.append(this.offsetString(4))
        return sb.toString()
    }

    // ── 解析 ───────────────────────────────────────────────────────

    public static func parse(str: String): DateTime {
        return DateTime.parseRfc3339(str)
    }

    public static func tryParse(str: String): Option<DateTime> {
        try {
            return Some(DateTime.parse(str))
        } catch (e: Exception) {
            return None
        }
    }

    public static func parse(str: String, format: DateTimeFormat): DateTime {
        return DateTime.parseFmt(str, format.format, false)
    }

    public static func parse(str: String, format: String): DateTime {
        return DateTime.parseFmt(str, format, false)
    }

    static func parseRfc3339(str: String): DateTime {
        return DateTime.parseFmt(str, "yyyy-MM-ddTHH:mm:ssOOOO", true)
    }

    static func parseFmt(str: String, format: String, isRFC3339: Bool): DateTime {
        __w241a_fmt_validate(format)
        let p = __W241aParser(str)
        var year = 1000000000
        var month = -1
        var day = -1
        var hour = -1
        var minute = -1
        var second = -1
        var nanosecond = -1
        var zoneOffset = 1000000000
        var zoneInfo = ""
        var dayOfYear = -1
        var dayOfWeek = -1
        var isoYear = 1000000000
        var isoWeek = 0
        var apmFlag = 0
        var is24 = true
        var era = false
        var i = 0
        while (i < format.size) {
            let b = Int64(format[i])
            let m = __w241a_spec_max(b)
            if (m < 0) {
                let rl = __w241a_rune_len(b)
                p.expectChar(format[i..i + rl])
                i = i + rl
                continue
            }
            var j = i + 1
            while (j < format.size && Int64(format[j]) == b) {
                j = j + 1
            }
            let len = j - i
            if (b == 121) { year = p.parseYear(year, len) }
            else if (b == 89) { isoYear = p.parseYear(isoYear, len) }
            else if (b == 77) { month = p.parseMonth(month, len) }
            else if (b == 100) { day = p.parseDayOfMonth(day, len) }
            else if (b == 72) { hour = p.parseHour24(hour, len) }
            else if (b == 104) { hour = p.parseHour12(hour, len); is24 = false }
            else if (b == 109) { minute = p.parseMinute(minute, len) }
            else if (b == 115) { second = p.parseSecond(second, len, isRFC3339); nanosecond = p.lastNs }
            else if (b == 83) { nanosecond = p.parseNano(nanosecond, len) }
            else if (b == 79) { zoneOffset = p.parseOffsetLen(zoneOffset, len) }
            else if (b == 90) { zoneOffset = p.parseGmtOffset(zoneOffset, len) }
            else if (b == 122) { zoneInfo = p.parseZoneInfo(zoneInfo, len) }
            else if (b == 68) { dayOfYear = p.parseDayOfYear(dayOfYear) }
            else if (b == 97) { apmFlag = p.parseAmPm(apmFlag) }
            else if (b == 119) { dayOfWeek = p.parseDayOfWeek(dayOfWeek, len) }
            else if (b == 87) { isoWeek = p.parseIsoWeek(isoWeek, len) }
            else if (b == 71) { p.parseEra(era, len); era = true }
            i = j
        }
        p.checkEnd()
        if (year == 1000000000) {
            throw TimeParseException("Lack of year value.")
        }
        if (dayOfYear > 0) {
            let md = DateTime.dayOfYearToDate(dayOfYear, year)
            if (month > 0 && month != md[0]) {
                throw TimeParseException("Month value does not match dayOfYear.")
            }
            if (day > 0 && day != md[1]) {
                throw TimeParseException("DayOfMonth value does not match dayOfYear.")
            }
            month = md[0]
            day = md[1]
        }
        if (month == -1) {
            throw TimeParseException("Lack of month value.")
        }
        if (day == -1) {
            throw TimeParseException("Lack of dayOfMonth value.")
        }
        if (hour == -1) { hour = 0 }
        if (minute == -1) { minute = 0 }
        if (second == -1) { second = 0 }
        if (nanosecond == -1) { nanosecond = 0 }
        if (is24) {
            if (apmFlag == 1 && hour >= 12) {
                throw TimeParseException("The time is not in the morning.")
            }
            if (apmFlag == 2 && hour >= 0 && hour < 12) {
                throw TimeParseException("The time is not in the afternoon.")
            }
        } else {
            if (apmFlag == 2) {
                if (hour != 12) { hour = 12 + hour }
            } else {
                if (hour == 12) { hour = 0 }
            }
        }
        var utc = DateTime.ofUTC(year: 1970, month: 1, dayOfMonth: 1)
        try {
            utc = DateTime.ofUTC(
                year: year, month: month, dayOfMonth: day, hour: hour,
                minute: minute, second: second, nanosecond: nanosecond)
        } catch (e: IllegalArgumentException) {
            throw TimeParseException(e.message)
        }
        if (isoYear != 1000000000) {
            if (isoYear != utc.isoWeek[0]) {
                throw TimeParseException("The year based on ISO8601 does not match.")
            }
        }
        if (isoWeek != 0) {
            if (isoWeek != utc.isoWeek[1]) {
                throw TimeParseException("The week based on ISO8601 does not match.")
            }
        }
        if (dayOfWeek != -1) {
            if (dayOfWeek != utc.dayOfWeek.value()) {
                throw TimeParseException("The day of week does not match.")
            }
        }
        let local = __w241a_days_from_civil(year, month, day) * 86400 +
            hour * 3600 + minute * 60 + second
        return DateTime.buildParsed(local, nanosecond, zoneInfo, zoneOffset)
    }

    static func buildParsed(local: Int64, nanosecond: Int64, zoneInfo: String, zoneOffset: Int64): DateTime {
        if (zoneInfo == "") {
            if (zoneOffset != 1000000000) {
                var name = "GMT"
                if (zoneOffset != 0) { name = DateTime.zoneNameWithOffset(zoneOffset) }
                let zone = TimeZone(name, zoneOffset, 0)
                return DateTime.ofChecked(local - zoneOffset, nanosecond, zone)
            }
            return DateTime.ofChecked(local, nanosecond, TimeZone.Local)
        }
        var zone = TimeZone.UTC
        try {
            zone = TimeZone.load(zoneInfo)
        } catch (e: InvalidDataException) {
            throw TimeParseException("Illegal zone name or zone id.")
        }
        let dt = DateTime.ofChecked(local, nanosecond, zone)
        if (zoneOffset != 1000000000 && zoneOffset != dt.off) {
            throw TimeParseException("The zone offset does not match.")
        }
        return dt
    }

    static func zoneNameWithOffset(offset: Int64): String {
        var v = offset
        var sign = "+"
        if (v < 0) {
            sign = "-"
            v = 0 - v
        }
        let h = v / 3600
        let m = v % 3600 / 60
        let s = v % 60
        if (m == 0 && s == 0) {
            return "GMT" + sign + h.toString()
        }
        return "GMT" + sign + __w241a_pad_num(h, 2) + __w241a_pad_num(m, 2) + __w241a_pad_num(s, 2)
    }

    static func dayOfYearToDate(doy: Int64, year: Int64): (Int64, Int64) {
        let mx = if (__w241a_is_leap(year)) { 366 } else { 365 }
        if (doy > mx) {
            throw TimeParseException(
                "DayOfYear value in " + year.toString() + " must be in [1, " + mx.toString() + "].")
        }
        var m = 1
        var rest = doy
        while (m <= 12) {
            let dim = __w241a_days_in_month(m, year)
            if (rest <= dim) {
                return (m, rest)
            }
            rest = rest - dim
            m = m + 1
        }
        return (12, 31)
    }
}

// ── 字节级解析器 ───────────────────────────────────────────────────

class __W241aParser {
    let s: String
    var index: Int64
    var parseLen: Int64
    var lastNs: Int64

    init(s: String) {
        this.s = s
        this.index = 0
        this.parseLen = 0
        this.lastNs = -1
    }

    func remaining(): Int64 {
        return this.s.size - this.index
    }

    func peek(): Int64 {
        if (this.index >= this.s.size) { return -1 }
        return Int64(this.s[this.index])
    }

    func byteAt(i: Int64): Int64 {
        if (i < 0 || i >= this.s.size) { return -1 }
        return Int64(this.s[i])
    }

    func advance(): Unit {
        this.index = this.index + 1
    }

    func runeIndex(bytePos: Int64): Int64 {
        var n = 0
        var i = 0
        while (i < bytePos && i < this.s.size) {
            let b = this.byteAt(i)
            if (b < 128 || b >= 192) { n = n + 1 }
            i = i + 1
        }
        return n
    }

    func charAt(i: Int64): String {
        let b = this.byteAt(i)
        let n = __w241a_rune_len(b)
        return this.s[i..i + n]
    }

    func expectChar(ch: String): Unit {
        if (this.index >= this.s.size) {
            throw TimeParseException("No value to match \"" + ch + "\".")
        }
        if (this.index + ch.size > this.s.size || this.s[this.index..this.index + ch.size] != ch) {
            throw TimeParseException(
                "Fail to parse at index " + this.runeIndex(this.index).toString() + ": \"" +
                this.charAt(this.index) + "\" should be \"" + ch + "\".")
        }
        this.index = this.index + ch.size
    }

    func twoDigits(): Int64 {
        this.parseLen = 2
        if (this.remaining() < 2) {
            throw TimeParseException(
                "Fail to parse at index " + this.runeIndex(this.index).toString() + ": insufficient remaining length.")
        }
        let v = this.getInteger()
        this.index = this.index + 2
        return v
    }

    func getInteger(): Int64 {
        var res = 0
        var i = this.index
        while (i < this.index + this.parseLen) {
            let c = this.byteAt(i)
            if (__w241a_is_digit(c)) {
                res = res * 10 + (c - 48)
            } else {
                throw TimeParseException(
                    "Fail to parse at index " + this.runeIndex(i).toString() + ": \"" +
                    this.charAt(i) + "\" should be integer.")
            }
            i = i + 1
        }
        return res
    }

    func parseInteger(length: Int64): Int64 {
        this.parseLen = length
        if (this.remaining() < length) {
            throw TimeParseException(
                "Fail to parse at index " + this.runeIndex(this.index).toString() + ": insufficient remaining length.")
        }
        return this.getInteger()
    }

    func parseExtraInteger(length: Int64): Int64 {
        if (length == 1) {
            if (this.remaining() > 1 && __w241a_is_digit(this.byteAt(this.index + 1))) {
                return this.parseInteger(2)
            }
            return this.parseInteger(1)
        }
        return this.parseInteger(2)
    }

    func parseYear4(): Int64 {
        var positive = 1
        if (this.peek() == 45) {
            positive = -1
            this.advance()
        }
        if (this.remaining() < 4) {
            throw TimeParseException(
                "Fail to parse at index " + this.runeIndex(this.index).toString() + ": year value is not correct.")
        }
        this.parseLen = 4
        let v = this.getInteger()
        this.index = this.index + 4
        return positive * v
    }

    func parseYear(value: Int64, length: Int64): Int64 {
        if (value != 1000000000) {
            throw TimeParseException("Extra year format.")
        }
        var positive = 1
        if (this.peek() == 45) {
            positive = -1
            this.advance()
        }
        var plen = length
        if (length < 5 && length != 2) { plen = 4 }
        if (this.remaining() >= plen) {
            this.parseLen = plen
            var v = this.getInteger()
            if (length == 2) {
                if (v >= 69) { v = v + 1900 } else { v = v + 2000 }
            }
            this.index = this.index + plen
            return positive * v
        }
        throw TimeParseException(
            "Fail to parse at index " + this.runeIndex(this.index).toString() + ": year value is not correct.")
    }

    func matchValue(names: Array<String>): Int64 {
        var i = 0
        while (i < names.size) {
            let nm = names[i]
            if (__w241a_starts(this.s, this.index, nm)) {
                this.parseLen = nm.size
                return i
            }
            i = i + 1
        }
        throw TimeParseException("Fail to parse dayOfWeek or month.")
    }

    func parseMonth(value: Int64, length: Int64): Int64 {
        if (value != -1) {
            throw TimeParseException("Extra month format.")
        }
        var v = 0
        if (length == 1) {
            v = this.parseExtraInteger(length)
        } else if (length == 2) {
            v = this.parseInteger(length)
        } else if (length == 3) {
            v = this.matchValue(["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"]) + 1
        } else {
            v = this.matchValue(["January", "February", "March", "April", "May", "June", "July", "August",
                "September", "October", "November", "December"]) + 1
        }
        if (v < 1 || v > 12) {
            throw TimeParseException("Month value must be in [1, 12].")
        }
        this.index = this.index + this.parseLen
        return v
    }

    func parseDayOfMonth(value: Int64, length: Int64): Int64 {
        if (value != -1) {
            throw TimeParseException("Extra dayOfMonth format.")
        }
        let v = this.parseExtraInteger(length)
        this.index = this.index + this.parseLen
        return v
    }

    func parseHour24(value: Int64, length: Int64): Int64 {
        if (value != -1) {
            throw TimeParseException("Extra hour format.")
        }
        let v = this.parseExtraInteger(length)
        if (v > 23) {
            throw TimeParseException("Hour value in format \"HH\" must be in [0, 23].")
        }
        this.index = this.index + this.parseLen
        return v
    }

    func parseHour12(value: Int64, length: Int64): Int64 {
        if (value != -1) {
            throw TimeParseException("Extra hour format.")
        }
        let v = this.parseExtraInteger(length)
        if (v > 12 || v == 0) {
            throw TimeParseException("Hour value in format \"hh\" must be in [1, 12].")
        }
        this.index = this.index + this.parseLen
        return v
    }

    func parseMinute(value: Int64, length: Int64): Int64 {
        if (value != -1) {
            throw TimeParseException("Extra minute format.")
        }
        let v = this.parseExtraInteger(length)
        if (v > 59) {
            throw TimeParseException("Minute value must be in [0, 59].")
        }
        this.index = this.index + this.parseLen
        return v
    }

    func parseSecond(value: Int64, length: Int64, isRFC3339: Bool): Int64 {
        if (value != -1) {
            throw TimeParseException("Extra second format.")
        }
        let v = this.parseExtraInteger(length)
        if (v > 59) {
            throw TimeParseException("Second value must be in [0, 59].")
        }
        this.index = this.index + this.parseLen
        if (isRFC3339 && this.remaining() > 2 && this.peek() == 46) {
            this.advance()
            this.lastNs = this.parseFraction(9)
        } else {
            this.lastNs = -1
        }
        return v
    }

    func parseFraction(maxLen: Int64): Int64 {
        var len = this.remaining()
        if (len > maxLen) { len = maxLen }
        var nano = 0
        var got = 0
        while (got < len) {
            let c = this.peek()
            if (!__w241a_is_digit(c)) { break }
            nano = nano * 10 + (c - 48)
            got = got + 1
            this.advance()
        }
        if (got == 0) {
            throw TimeParseException("Lack of nanosecond value.")
        }
        var i = got
        while (i < 9) {
            nano = 10 * nano
            i = i + 1
        }
        return nano
    }

    func parseNano(value: Int64, length: Int64): Int64 {
        if (value != -1) {
            throw TimeParseException("Extra nanosecond format.")
        }
        let v = this.parseInteger(length * 3)
        this.index = this.index + this.parseLen
        var n = v
        var i = length * 3
        while (i < 9) {
            n = 10 * n
            i = i + 1
        }
        return n
    }

    func parseOffsetLen(value: Int64, length: Int64): Int64 {
        if (value != 1000000000) {
            throw TimeParseException("Extra zone offset format.")
        }
        if (length < 4) {
            let need = 3 * length - 1
            if (this.remaining() < need + 1) {
                throw TimeParseException("Illegal zone offset value.")
            }
            return this.parseOffsetDate(length)
        }
        if (this.remaining() < 1) {
            throw TimeParseException("Illegal zone offset value.")
        }
        if (this.peek() == 90) {
            this.advance()
            return 0
        }
        if (this.remaining() < 6) {
            throw TimeParseException("Illegal zone offset value.")
        }
        if (this.remaining() < 9) {
            return this.parseOffsetDate(2)
        }
        if (this.byteAt(this.index + 6) == 58 && __w241a_is_digit(this.byteAt(this.index + 7)) &&
            __w241a_is_digit(this.byteAt(this.index + 8))) {
            return this.parseOffsetDate(3)
        }
        return this.parseOffsetDate(2)
    }

    func parseOffsetDate(length: Int64): Int64 {
        var positive = 0
        if (this.peek() == 43) { positive = 1 }
        else if (this.peek() == 45) { positive = -1 }
        else { throw TimeParseException("Zone offset should start with \"+\" or \"-\".") }
        this.advance()
        var times = length
        var offset = 0
        var unit = 3600
        while (times > 0) {
            this.parseLen = 2
            if (this.remaining() < 2) {
                throw TimeParseException("Illegal zone offset value.")
            }
            let num = this.getInteger()
            let done = length - times
            if (done == 0 && ((positive == 1 && num > 25) || (positive == -1 && num > 24))) {
                throw TimeParseException("The hour in offset should be in [-24, 25].")
            } else if (done > 0 && num > 59) {
                throw TimeParseException("The minute or second in offset should be in [0, 59].")
            }
            times = times - 1
            offset = offset + num * unit
            unit = unit / 60
            this.index = this.index + 2
            if (times == 0) { break }
            if (this.peek() != 58) {
                throw TimeParseException(
                    "Fail to parse at index " + this.runeIndex(this.index).toString() + ": \"" +
                    this.charAt(this.index) + "\" should be \":\".")
            }
            this.advance()
        }
        return offset * positive
    }

    func parseGmtOffset(value: Int64, length: Int64): Int64 {
        if (value != 1000000000) {
            throw TimeParseException("Extra zone offset format.")
        }
        if (this.remaining() < 5) {
            throw TimeParseException("Illegal zone offset value.")
        }
        if (!__w241a_starts(this.s, this.index, "GMT")) {
            throw TimeParseException("Illegal offset form.")
        }
        this.index = this.index + 3
        if (length == 1) {
            var positive = 0
            if (this.peek() == 43) { positive = 1 }
            else if (this.peek() == 45) { positive = -1 }
            else { throw TimeParseException("Zone offset should start with \"+\" or \"-\".") }
            this.advance()
            if (this.remaining() > 1 && __w241a_is_digit(this.byteAt(this.index)) &&
                __w241a_is_digit(this.byteAt(this.index + 1))) {
                this.parseLen = 2
                let v = this.getInteger()
                this.index = this.index + 2
                return v * 3600 * positive
            }
            if (this.remaining() > 0 && __w241a_is_digit(this.byteAt(this.index))) {
                this.parseLen = 1
                let v = this.getInteger()
                this.index = this.index + 1
                return v * 3600 * positive
            }
            throw TimeParseException("Illegal offset form.")
        }
        return this.parseOffsetLen(value, length)
    }

    func parseZoneInfo(value: String, length: Int64): String {
        if (value != "") {
            throw TimeParseException("Extra zone id format.")
        }
        if (length == 4) {
            var slash = false
            var i = this.index
            while (i < this.s.size) {
                let c = this.byteAt(i)
                let okc = __w241a_is_alpha(c) || __w241a_is_digit(c) || c == 95 || c == 45
                if (okc || (c == 47 && !slash)) {
                    if (c == 47) { slash = true }
                } else {
                    break
                }
                i = i + 1
            }
            let idv = this.s[this.index..i]
            this.index = i
            return idv
        }
        var i = this.index
        while (i < this.s.size) {
            let c = this.byteAt(i)
            if (!__w241a_is_upper(c)) { break }
            i = i + 1
        }
        let name = this.s[this.index..i]
        this.index = i
        return name
    }

    func parseAmPm(flag: Int64): Int64 {
        if (flag != 0) {
            throw TimeParseException("Extra AM/PM value.")
        }
        if (this.remaining() < 2) {
            throw TimeParseException("Illegal AM/PM value.")
        }
        if (this.charAt(this.index) == "A" && this.charAt(this.index + 1) == "M") {
            this.index = this.index + 2
            return 1
        }
        if (this.charAt(this.index) == "P" && this.charAt(this.index + 1) == "M") {
            this.index = this.index + 2
            return 2
        }
        throw TimeParseException("Illegal AM/PM value.")
    }

    func parseDayOfWeek(value: Int64, length: Int64): Int64 {
        if (value != -1) {
            throw TimeParseException("Extra dayOfWeek format.")
        }
        var v = 0
        if (length == 1) {
            v = this.parseExtraInteger(length)
        } else if (length == 2) {
            v = this.parseInteger(length)
        } else if (length == 3) {
            v = this.matchValue(["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"])
        } else {
            v = this.matchValue(["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"])
        }
        this.index = this.index + this.parseLen
        return v
    }

    func parseIsoWeek(value: Int64, length: Int64): Int64 {
        if (value != 0) {
            throw TimeParseException("Extra isoWeek format.")
        }
        let v = this.parseExtraInteger(length)
        this.index = this.index + this.parseLen
        return v
    }

    func parseEra(value: Bool, length: Int64): Unit {
        if (value) {
            throw TimeParseException("Extra era value.")
        }
        var size = 1
        if (length == 2) { size = 2 }
        else if (length >= 3) { size = 11 }
        if (this.remaining() < size) {
            throw TimeParseException("Illegal era value.")
        }
        let str = this.s[this.index..this.index + size]
        if (!(str == "A" || str == "AD" || str == "Anno Domini")) {
            throw TimeParseException("Illegal era value.")
        }
        this.index = this.index + size
    }

    func parseDayOfYear(value: Int64): Int64 {
        if (value != -1) {
            throw TimeParseException("Extra dayOfYear format.")
        }
        if (this.index >= this.s.size) {
            throw TimeParseException("No dayOfYear value to match.")
        }
        var len = this.remaining()
        if (len > 3) { len = 3 }
        var res = 0
        var pos = -1
        var i = this.index
        while (i < this.index + len) {
            let c = this.byteAt(i)
            if (__w241a_is_digit(c)) {
                res = res * 10 + (c - 48)
                pos = pos + 1
            } else {
                if (pos == -1) {
                    throw TimeParseException(
                        "Fail to parse at index " + this.runeIndex(i).toString() + ": dayOfYear value should be integer.")
                }
                break
            }
            i = i + 1
        }
        if (res == 0) {
            throw TimeParseException("Day of year can not be equal to 0.")
        }
        this.index = this.index + pos + 1
        return res
    }

    func checkEnd(): Unit {
        if (this.index < this.s.size) {
            throw TimeParseException("Extar value, start at index " + this.runeIndex(this.index).toString() + ".")
        }
    }
}

// ── MonoTime ───────────────────────────────────────────────────────

class MonoTime {
    let n: Int64
    init(n: Int64) {
        this.n = n
    }
    public static func now(): MonoTime {
        return MonoTime(__w241a_now_ns())
    }
    public operator func +(d: Duration): MonoTime {
        return MonoTime(__w241a_mono_add(this.n, d))
    }
    public operator func -(d: Duration): MonoTime {
        if (d.sec == -9223372036854775807 - 1) {
            throw ArithmeticException("The result exceeds the range of 'MonoTime'.")
        }
        return MonoTime(__w241a_mono_add(this.n, Duration(0 - d.sec, 0 - d.ns)))
    }
    public operator func -(o: MonoTime): Duration {
        let diff = this.n - o.n
        return Duration(__w241a_floor_div(diff, 1000000000), __w241a_floor_mod(diff, 1000000000))
    }
    public operator func ==(o: MonoTime): Bool {
        return this.n == o.n
    }
    public operator func !=(o: MonoTime): Bool {
        return this.n != o.n
    }
    public operator func <(o: MonoTime): Bool {
        return this.n < o.n
    }
    public operator func >(o: MonoTime): Bool {
        return this.n > o.n
    }
    public operator func <=(o: MonoTime): Bool {
        return this.n <= o.n
    }
    public operator func >=(o: MonoTime): Bool {
        return this.n >= o.n
    }
    public func compare(o: MonoTime): Ordering {
        if (this.n < o.n) { return Ordering.LT }
        if (this.n > o.n) { return Ordering.GT }
        return Ordering.EQ
    }
    public func hashCode(): Int64 {
        return (this.n % 1000000007) * 31
    }
    public func toString(): String {
        return this.n.toString()
    }
}

func __w241a_mono_add(base: Int64, d: Duration): Int64 {
    if (d.sec > 9223372036 || d.sec < -9223372036) {
        throw ArithmeticException("The result exceeds the range of 'MonoTime'.")
    }
    if (d.sec == 9223372036 && d.ns > 854775807) {
        throw ArithmeticException("The result exceeds the range of 'MonoTime'.")
    }
    let add = d.sec * 1000000000 + d.ns
    if (add > 0 && base > 9223372036854775807 - add) {
        throw ArithmeticException("The result exceeds the range of 'MonoTime'.")
    }
    if (add < 0 && base < -9223372036854775807 - 1 - add) {
        throw ArithmeticException("The result exceeds the range of 'MonoTime'.")
    }
    return base + add
}
