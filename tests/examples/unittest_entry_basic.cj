// 单元测试运行入口示例：@Test 类 + @TestCase 全部通过。
// 文件无 main：本编译器自动生成测试运行入口，逐个执行用例并汇总。
// 预期输出: 0
import std.collection.*

@Test
class BasicTest {
    @TestCase
    func expectNumbers(): Unit {
        @Expect(1 + 1, 2)
        @Expect(3 * 4, 12)
    }

    @TestCase
    func assertCondition(): Unit {
        @Assert(2 > 1)
        @Assert("abc" == "ab" + "c")
    }

    @TestCase
    func throwsMacro(): Unit {
        @ExpectThrows[IllegalArgumentException](throw IllegalArgumentException("x"))
        let e = @AssertThrows[IllegalArgumentException](throw IllegalArgumentException("boom"))
        @Expect(e.message, "boom")
    }
}
