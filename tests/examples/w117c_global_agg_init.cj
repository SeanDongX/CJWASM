// w117c：无类型标注的顶层元组/数组绑定按聚合类型登记，再赋值不再误判为「Int64 赋元组」
var pair = (3, 4)
var nums = [10, 20, 30]

main(): Int64 {
    pair = (5, 6)
    nums = [7, 8]
    return pair[1] + nums[0]
}

// 预期输出: 13
