// 异常轨迹回归（w60a）：数组越界 / 整数溢出在 try 内可捕获（catch(Exception)），
// 以及 try / catch 内 return 时 __in_try 计数平衡。下标与溢出常量经函数返回，
// 规避 cjc 的编译期常量检查（与未捕获异常栈探针 a07/d05 同源）。
// 预期输出: 118

func big_idx(): Int64 {
    return 10
}

func big(): Int64 {
    return 9223372036854775807
}

func oob(): Int64 {
    let a = [1, 2, 3]
    return a[big_idx()]
}

func add_over(): Int64 {
    let x = big()
    return x + 1
}

func ret_in_try(): Int64 {
    try {
        return 7
    } catch (e: Exception) {
        return 0
    }
}

main(): Int64 {
    var acc: Int64 = 0
    try {
        let a0 = oob()
        acc = acc + 1000000 + a0
    } catch (e: Exception) {
        acc = acc + 1
    }
    try {
        let a1 = add_over()
        acc = acc + 2000000 + a1
    } catch (e: Exception) {
        acc = acc + 10
    }
    acc = acc + ret_in_try()
    try {
        try {
            let a2 = oob()
            acc = acc + a2
        } catch (e: Exception) {
            return acc + 100
        }
    } catch (e: Exception) {
        acc = acc + 10000000
    }
    return acc
}
