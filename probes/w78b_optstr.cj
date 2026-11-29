import std.collection.*

main(): Int64 {
    let m = HashMap<Option<String>, Int64>()
    m[None] = 100
    m[Some("")] = 200
    m[Some("a")] = 300
    println(m.get(None).getOrThrow())
    println(m.get(Some("")).getOrThrow())
    println(m.get(Some("a")).getOrThrow())
    println(m.contains(None))
    println(m.contains(Some("")))
    println(m.contains(Some("b")))
    println(m.size)
    m[Some("")] = 201
    println(m.get(Some("")).getOrThrow())
    println(m.get(None).getOrThrow())
    println(m.size)
    return 0
}
