main(): Int64 {
    let s50 = "0123456789abcdefghij0123456789abcdefghij01234567"
    let s100 = "0123456789abcdefghij0123456789abcdefghij0123456789abcdefghij0123456789abcdefghij0123456789abcdefghij"
    let s49 = "0123456789abcdefghij0123456789abcdefghij0123456"
    let s200 = s100 + s100
    println(s49.hashCode())
    println(s50.hashCode())
    println(s100.hashCode())
    println(s200.hashCode())
    return 0
}
