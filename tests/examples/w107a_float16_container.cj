// w107a 回归：Float16 容器元素精度。
// 容器槽位按 f64 位型存储浮点值：Float16 读取须 half 舍入；快照
//（toArray / HashMap.values）须解码 f64→f32 而非 I64→I32 截断。
// cjc 1.0.5 可编译，stdout 逐字节一致。
import std.collection.*

main(): Int64 {
    let list = ArrayList<Float16>()
    list.add(0.1)
    list.add(0.2)
    list.add(0.3)
    println(list[0].toString())
    println((list[0] + list[1]).toString())
    var s: Float16 = 0.0
    for (x in list) { s = s + x }
    println(s.toString())

    let arr = list.toArray()
    println((arr[0] + arr[1] + arr[2]).toString())

    let m = HashMap<Int64, Float16>()
    m[1] = 0.1
    m[2] = 0.2
    var t: Float16 = 0.0
    for (v in m.values()) { t = t + v }
    println(t.toString())

    let f32list = ArrayList<Float32>()
    f32list.add(0.1)
    f32list.add(0.2)
    let f32arr = f32list.toArray()
    println((f32arr[0] + f32arr[1]).toString())
    return 0
}
