// 单元测试运行入口示例：一个用例失败不影响其余用例，汇总计为失败。
// 预期输出: 1
@Test
class FailureTest {
    @TestCase
    func good(): Unit {
        @Expect(1, 1)
    }

    @TestCase
    func bad(): Unit {
        @Expect(1 + 1, 3)
    }

    @TestCase
    func stillRuns(): Unit {
        @Assert(2 + 2, 4)
    }
}
