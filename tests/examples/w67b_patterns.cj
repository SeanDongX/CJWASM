// w67b: 模式匹配纵深 — D4 兄弟子类类型模式 / D5 元组类型标注模式 /
//       D6 泛型枚举 match / D16 `|` 通配类型模式
open class Animal {
    let name: String
    init(n: String) { name = n }
}

class Dog <: Animal {
    var age: Int64
    init(n: String, a: Int64) { super(n); this.age = a }
}

class Bird <: Animal {
    var age: Int64
    init(n: String, a: Int64) { super(n); this.age = a }
}

// D4：兄弟子类类型模式须按精确运行期类型判别（Bird 不得被当作 Dog）。
func classify(a: Animal): String {
    match (a) {
        case d: Dog where d.age > 3 => "old-dog ${d.name}"
        case d: Dog => "dog ${d.name}"
        case b: Bird where b.age > 3 => "old-bird ${b.name}"
        case b: Bird => "bird ${b.name}"
        case _ => "other"
    }
}

// D5：元组元素类型标注模式按标注类型逐元素解包。
func tupleDesc(p: (Int64, String)): String {
    match (p) {
        case (a: Int64, b: String) => "is ${a}-${b}"
        case _ => "?"
    }
}

// D6：泛型函数内 match 泛型枚举。
enum MyResult<T, E> {
    | Ok(T)
    | Err(E)
}

func describe<T, E>(r: MyResult<T, E>, f: (T) -> String): String {
    match (r) {
        case Ok(x) => "ok:" + f(x)
        case Err(e) => "err"
    }
}

// D16：`|` 中的通配类型模式 `_: T`（非绑定）应被接受并任一命中。
func kind(v: Any): String {
    match (v) {
        case _: Int64 | _: Float64 => "number"
        case s: String => "string:${s}"
        case _: Bool => "bool"
        case _ => "other"
    }
}

main(): Int64 {
    println(classify(Dog("rex", 5)))
    println(classify(Dog("pup", 1)))
    println(classify(Bird("tu", 4)))
    println(classify(Bird("bi", 2)))
    println(tupleDesc((3, "x")))
    let r1: MyResult<Int64, String> = Ok(42)
    let r2: MyResult<Int64, String> = Err("bad")
    println(describe(r1, { x: Int64 => x.toString() }))
    println(describe(r2, { x: Int64 => x.toString() }))
    println(kind(42))
    println(kind(2.5))
    println(kind("hey"))
    println(kind(true))
    return 0
}
