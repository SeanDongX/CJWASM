// w90b: 被调函数抛出后，同函数内未守卫的 return 不得以陈旧局部二次抛异常覆盖原始异常
open class Boom <: Exception {
    public init(m: String) {
        super(m)
    }
}

func risky(x: Int64): Int64 {
    if (x > 0) {
        throw Boom("kaboom")
    }
    return x
}

func divide(v: Int64): Int64 {
    return 100 / v
}

func wrapper(x: Int64): Int64 {
    let v = risky(x)
    return divide(v)
}

main() {
    try {
        println(wrapper(5))
    } catch (e: Boom) {
        println("caught:" + e.message)
    }
}
// 预期输出: caught:kaboom
