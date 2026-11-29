// w88b: 裸名写 mut 属性（隐式 this / static 上下文）→ 调用 setter
class T {
    var m = 0
    mut prop p: Int64 {
        get() { m }
        set(v) { m = v }
    }
    func f() { p = 5 }
}
main() {
    let t = T()
    t.f()
    println(t.p)
}
// 预期输出: 5
