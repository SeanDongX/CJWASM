main(): Int64 {
    println(5.hashCode())
    println(0.hashCode())
    println((-1).hashCode())
    println("abc".hashCode())
    println("".hashCode())
    println("a".hashCode())
    println("hello".hashCode())
    println("中文".hashCode())
    let x: Int64 = 42
    println(x.hashCode())
    return 0
}
