// GC 继承/多态示例（G6）：继承 + 多态数组 + 覆盖方法 + super
// cjc 可编译；默认路径与 --gc 路径输出一致。

open class Animal {
    var kind: Int64;
    var age: Int64;

    init(kind: Int64, age: Int64) {
        this.kind = kind
        this.age = age
    }

    public open func speak(): Int64 {
        return 100
    }

    func getAge(): Int64 {
        return this.age
    }
}

class Dog <: Animal {
    var breed: Int64;

    init(kind: Int64, age: Int64, breed: Int64) {
        super(kind, age)
        this.breed = breed
    }

    public override func speak(): Int64 {
        return 101
    }

    func fetch(): Int64 {
        return this.breed + 10
    }
}

class Cat <: Animal {
    var indoor: Int64;

    init(kind: Int64, age: Int64, indoor: Int64) {
        super(kind, age)
        this.indoor = indoor
    }

    public override func speak(): Int64 {
        return 102
    }
}

func sumAges(arr: Array<Animal>): Int64 {
    var total = 0
    for (i in 0..arr.size) {
        total += arr[i].getAge()
    }
    return total
}

main(): Int64 {
    let dog = Dog(1, 5, 100)
    let cat = Cat(2, 4, 1)

    // 具体类型上的覆盖方法
    let d = dog.speak()          // 101
    let c = cat.speak()          // 102

    // 通过基类引用的字段与继承方法
    var a: Animal = dog
    let age = a.getAge()         // 5
    let kind = a.kind            // 1

    // 多态数组：Array<Animal> 存 Dog/Cat 实例
    let arr: Array<Animal> = [dog, cat]
    let total = sumAges(arr)     // 5 + 4 = 9
    let n = arr.size             // 2

    // super(...) + 子类自有方法
    let f = dog.fetch()          // 110

    println(d)
    println(c)
    println(age)
    println(kind)
    println(total)
    println(n)
    println(f)

    return d + c + age + kind + total + n + f  // 330
}
