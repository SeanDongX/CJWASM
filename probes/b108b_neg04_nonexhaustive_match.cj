// b108b_neg04: 非穷尽 match（枚举少一分支）→ cjc 拒绝
enum Three {
    | A
    | B
    | C
}

main() {
    let t = A
    println(match (t) {
        case A => 1
        case B => 2
    })
}
