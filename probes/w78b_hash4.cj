main(): Int64 {
    let a = "a"
    let b = "b"
    let c = "c"
    let ab = a + b
    let abc = ab + c
    let abcd = abc + "d"
    println(ab.hashCode())
    println(abc.hashCode())
    println(abcd.hashCode())
    println("ab".hashCode())
    println("abc".hashCode())
    let s1 = "xy"
    let s2 = "xyz"
    println(s1.hashCode())
    println(s2.hashCode())
    return 0
}
