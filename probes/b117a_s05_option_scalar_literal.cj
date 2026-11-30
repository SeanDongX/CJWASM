// b117a_s05: Option 标量字面量适配（UInt8/UInt32/Float64/Float32）与 !=
main() {
    let u: Option<UInt8> = Some(200)
    println(u == 200)
    println(u != 200)
    println(u == 201)
    let u32: Option<UInt32> = Some(4294967295)
    println(u32 == 4294967295)
    let f: Option<Float64> = Some(2.5)
    println(f == 2.5)
    println(f != 2.5)
    let f32: Option<Float32> = Some(1.25)
    println(f32 == 1.25)
}
// 预期输出: true
