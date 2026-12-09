// 单元测试运行入口示例：@Expect 的比较遵循 == 语义（字符串/集合按内容比较）。
// 预期输出: 0
import std.collection.*

@Test
class ValueSemanticsTest {
    @TestCase
    func collectionsCompareByContent(): Unit {
        @Expect(ArrayList<Int64>([1, 2, 3]), ArrayList<Int64>([1, 2, 3]))
        @Expect([1, 2, 3], [1, 2, 3])
    }

    @TestCase
    func stringsCompareByContent(): Unit {
        let s = "ab" + "c"
        @Expect(s, "abc")
        @Assert(s != "abd")
    }

    @TestCase
    func optionsCompareStructurally(): Unit {
        @Expect(Option<Int64>.Some(7), Option<Int64>.Some(7))
        @Expect(Option<Int64>.None, Option<Int64>.None)
    }
}
