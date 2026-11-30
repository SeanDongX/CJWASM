// w100b 回归示例：sema 严格化后的合法形态（必须继续编译成功）。
//
// 对应 w100b 三项 sema 修复的正向面：
//   1. 跨文件/本地类型别名在标注中被解析到真实类型（保底不误伤合法赋值）；
//   2. 带后缀浮点字面量按确定类型参与可赋值性判定（同类赋值合法）；
//   3. `Object` 作为类层根类型，class 实例可赋给它（值类型除外）。
type Pair = (Int64, Int64)

open class Base {}

main() {
    var p : Pair = (1, 2)
    var a : Int64 = 0
    var b : Int64 = 0
    (a, b) = (3, 4)
    var o : Object = Base()
    var f16v : Float16 = 1.0f16
    var f32v : Float32 = 1.0f32
    var f64v : Float64 = 1.0f64
    var unsuffixed : Float64 = 1.0
    return 0
}
