// 异常语义回归测试（w58a）：Exception.message / 多 catch 类型匹配 /
// 跨函数异常传播 / catch 内 rethrow / finally 于 return 时执行。
// 预期输出: 111111

class MyErr <: Exception {
    let code: Int64
    init(m: String, c: Int64) {
        super(m)
        code = c
    }
}

class QErr <: Exception {
    init(m: String) {
        super(m)
    }
}

class PErr <: Exception {
    init(m: String) {
        super(m)
    }
}

func risky(x: Int64): Int64 {
    if (x < 0) {
        throw Exception("neg")
    }
    return x * 2
}

func rethrower(): Int64 {
    try {
        throw Exception("origin")
    } catch (e: Exception) {
        throw Exception("second")
    }
}

func fin(): Int64 {
    try {
        return 1
    } finally {
        println("finally-ran")
    }
}

main(): Int64 {
    var acc: Int64 = 0

    // D1: 自定义异常的基类 message 与自有字段 code
    try {
        throw MyErr("boom", 42)
    } catch (e: MyErr) {
        if (e.message.size == 4) { acc = acc + 1 }
        if (e.code == 42) { acc = acc + 10 }
    }

    // D2: 多 catch 顺序——PErr 无关应跳过，QErr 命中
    try {
        throw QErr("q")
    } catch (e: PErr) {
        acc = acc + 1000000
    } catch (e: QErr) {
        if (e.message.size == 1) { acc = acc + 100 }
    }

    // D3: 跨函数传播——risky 内抛出，main 内捕获
    try {
        let a = risky(-1)
        acc = acc + 999999
    } catch (e: Exception) {
        if (e.message.size == 3) { acc = acc + 1000 }
    }

    // D3: catch 内 rethrow，异常向外传播到外层 catch
    try {
        let b = rethrower()
        acc = acc + 888888
    } catch (e: Exception) {
        if (e.message.size == 6) { acc = acc + 10000 }
    }

    // D3: finally 在 return 时执行，返回值仍为 try 中的 1
    let f = fin()
    if (f == 1) { acc = acc + 100000 }

    return acc
}
