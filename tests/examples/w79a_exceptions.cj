// w79a: 异常路径纵深回归 —— finally 无条件执行（正常/return/异常传播/finally 内 throw
// 覆盖）、throw 命中复合赋值 RHS 时不提交陈旧值、泛型异常子类按单态化类型 catch。
class GenErr<T> <: Exception where T <: ToString {
    let payload: T

    init(payload: T) {
        super("gen")
        this.payload = payload
    }
}

func check<T>(v: T) where T <: ToString {
    throw GenErr<T>(v)
}

func runGen<T>(v: T): Unit where T <: ToString {
    try {
        check<T>(v)
        println("notreached")
    } catch (e: GenErr<T>) {
        println("gen:${e.payload}")
    } finally {
        println("fin-gen:${v}")
    }
}

func finReturn(n: Int64): Int64 {
    try {
        if (n < 0) {
            throw Exception("neg")
        }
        return n * 2
    } finally {
        println("fin-return:${n}")
    }
}

func finThrow(): Unit {
    try {
        throw Exception("orig")
    } finally {
        println("fin-override")
        throw Exception("fromfin")
    }
}

func nested(): Unit {
    try {
        try {
            throw Exception("deep")
        } finally {
            println("inner-fin")
        }
    } finally {
        println("outer-fin")
    }
}

main(): Unit {
    try {
        println("body")
    } finally {
        println("normal-fin")
    }
    println(finReturn(3))
    try {
        finReturn(-1)
    } catch (e: Exception) {
        println("caught:${e.message}")
    }
    try {
        finThrow()
    } catch (e: Exception) {
        println("override:${e.message}")
    }
    try {
        nested()
    } catch (e: Exception) {
        println("nested:${e.message}")
    }
    var t: Int64 = 0
    var ok: Int64 = 0
    var bad: Int64 = 0
    for (j in 0..4) {
        try {
            t = t + 100 / (j - 1)
            ok = ok + 1
        } catch (e: Exception) {
            bad = bad + 1
            t = t + 1
        }
    }
    println("ok=${ok} bad=${bad} total=${t}")
    runGen<Int64>(123456)
    runGen<String>("abcdef")
    println("done")
}
// 预期输出: done
