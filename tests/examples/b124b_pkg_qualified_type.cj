// w124b：包限定类型名带类型实参（A.2.4(8) `pkg.Type<T>`）解析回归
import std.collection

main() {
    let v: collection.ArrayList<Int64> = collection.ArrayList<Int64>()
    println(5)
}
// 预期输出: 5
