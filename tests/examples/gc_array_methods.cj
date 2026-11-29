// G5b: Array 方法（clone/slice/concat/contains/indexOf/reverse/fill）。
// Array<Int64> 在线性与 --gc 下都走线性实现；Array<Point> 在 --gc 下走 wasm array。
// 预期输出:
// clone2=30
// cloneeq=true
// slicelen=2
// slice0=20
// concatlen=7
// concat6=70
// contains20=true
// contains99=false
// indexOf30=Some(2)
// indexOf99=None
// rev0=4
// rev3=1
// fill0=9
// pclonelen=3
// pcloneidx=Some(1)
// pslicelen=2
// pslicedx=Some(0)
// pconcatlen=4
// pconcatidx=Some(2)
// pcontains=true
// pcontains_miss=false
// pindex=Some(1)
// pindex_miss=None
// prev0=Some(0)
// pfill0=Some(0)
// tq=Q(7)
// oq=Some(Q(7))
// nq=None

class Point <: Equatable<Point> {
    var v: Int64;
    init(v: Int64) {
        this.v = v
    }
    // w70b（项 5，compat 语义）：Array<Point>.contains/indexOf 要求 Point <: Equatable<Point>。
    public operator func ==(o: Point): Bool {
        return this.v == o.v
    }
    public operator func !=(o: Point): Bool {
        return this.v != o.v
    }
}

class Q <: ToString {
    var y: Int64;
    init(y: Int64) {
        this.y = y
    }
    public func toString(self: Q): String {
        return "Q(${self.y})"
    }
}

main() {
    let a: Array<Int64> = [10, 20, 30, 40, 50]
    let c = a.clone()
    println("clone2=${c[2]}")
    println("cloneeq=${c[2] == 30}")
    let s = a.slice(1, 2)
    println("slicelen=${s.size}")
    println("slice0=${s[0]}")
    let b: Array<Int64> = [60, 70]
    let cc = a.concat(b)
    println("concatlen=${cc.size}")
    println("concat6=${cc[6]}")
    println("contains20=${a.contains(20)}")
    println("contains99=${a.contains(99)}")
    println("indexOf30=${a.indexOf(30)}")
    println("indexOf99=${a.indexOf(99)}")
    var r: Array<Int64> = [1, 2, 3, 4]
    r.reverse()
    println("rev0=${r[0]}")
    println("rev3=${r[3]}")
    var f: Array<Int64> = [1, 2, 3]
    f.fill(9)
    println("fill0=${f[0]}")

    let p0 = Point(0)
    let p1 = Point(1)
    let p2 = Point(2)
    let arr: Array<Point> = [p0, p1, p2]
    let cl = arr.clone()
    println("pclonelen=${cl.size}")
    println("pcloneidx=${cl.indexOf(p1)}")
    let sl = arr.slice(1, 2)
    println("pslicelen=${sl.size}")
    println("pslicedx=${sl.indexOf(p1)}")
    let arr2: Array<Point> = [p2]
    let ct = arr.concat(arr2)
    println("pconcatlen=${ct.size}")
    println("pconcatidx=${ct.indexOf(p2)}")
    println("pcontains=${arr.contains(p1)}")
    let miss = Point(9)
    println("pcontains_miss=${arr.contains(miss)}")
    println("pindex=${arr.indexOf(p1)}")
    println("pindex_miss=${arr.indexOf(miss)}")
    var rv: Array<Point> = [p0, p1, p2]
    rv.reverse()
    println("prev0=${rv.indexOf(p2)}")
    var fl: Array<Point> = [p0, p0, p0]
    fl.fill(p1)
    println("pfill0=${fl.indexOf(p1)}")

    let tq = Q(7)
    println("tq=${tq}")
    let oq: Option<Q> = Some(tq)
    let nq: Option<Q> = None
    println("oq=${oq}")
    println("nq=${nq}")
}
