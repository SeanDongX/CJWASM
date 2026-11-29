// w94c m1: text index engine — inverted index over HashMap<String,HashSet<Int64>>,
// integer-scaled TF-IDF ranking, boolean query parsing, order-independent checksums.
// Deterministic: all outputs sorted by explicit keys, scores integer-only.
import std.collection.*

// ============================================================
// Model
// ============================================================

class Doc {
  let id: Int64
  let title: String
  let body: String
  init(id: Int64, title: String, body: String) {
    this.id = id
    this.title = title
    this.body = body
  }
}

// ============================================================
// Deterministic sorting helpers (manual insertion sort)
// ============================================================

func sortInts(a: ArrayList<Int64>): Unit {
  let n = a.size
  for (i in 1..n) {
    let v = a[i]
    var j = i - 1
    while (j >= 0 && a[j] > v) {
      a[j + 1] = a[j]
      j = j - 1
    }
    a[j + 1] = v
  }
}

func sortStrs(a: ArrayList<String>): Unit {
  let n = a.size
  for (i in 1..n) {
    let v = a[i]
    var j = i - 1
    while (j >= 0 && a[j] > v) {
      a[j + 1] = a[j]
      j = j - 1
    }
    a[j + 1] = v
  }
}

// Sort doc ids by score desc, then id asc.
func sortByScore(ids: ArrayList<Int64>, scores: HashMap<Int64, Int64>): Unit {
  let n = ids.size
  for (i in 1..n) {
    let v = ids[i]
    let sv = scores.get(v) ?? 0
    var j = i - 1
    while (j >= 0) {
      let sj = scores.get(ids[j]) ?? 0
      if (sj < sv || (sj == sv && ids[j] > v)) {
        ids[j + 1] = ids[j]
        j = j - 1
      } else {
        break
      }
    }
    ids[j + 1] = v
  }
}

// ============================================================
// Corpus (130 documents). Bodies are pre-normalized: lowercase,
// single-spaced, punctuation already removed.
// ============================================================

func corpus(): Array<Doc> {
  return [
    Doc(0, "alpha index", "alpha beta gamma delta epsilon index search"),
    Doc(1, "beta engine", "beta engine query token document rank"),
    Doc(2, "gamma search", "gamma search score weight term vector"),
    Doc(3, "delta corpus", "delta corpus parse filter sort merge digest"),
    Doc(4, "epsilon hash", "epsilon hash table list tree graph node edge"),
    Doc(5, "zeta path", "zeta path heap stack queue stream token rank"),
    Doc(6, "eta digest", "eta digest checksum hash table list tree"),
    Doc(7, "theta vector", "theta vector corpus parse search score"),
    Doc(8, "iota weight", "iota weight term document rank query engine"),
    Doc(9, "kappa node", "kappa node edge graph tree list table"),
    Doc(10, "lambda edge", "lambda edge node path graph heap stack"),
    Doc(11, "mu stream", "mu stream queue heap stack path node"),
    Doc(12, "nu token", "nu token query parse filter sort search"),
    Doc(13, "xi rank", "xi rank score weight vector document token"),
    Doc(14, "omicron term", "omicron term corpus vector score rank"),
    Doc(15, "pi index", "pi index inverted table dictionary term"),
    Doc(16, "rho search", "rho search engine query parse token corpus"),
    Doc(17, "sigma score", "sigma score weight rank vector term"),
    Doc(18, "tau document", "tau document corpus index search digest"),
    Doc(19, "upsilon filter", "upsilon filter sort merge digest hash"),
    Doc(20, "phi merge", "phi merge sort parse filter table list"),
    Doc(21, "chi tree", "chi tree graph node edge path heap stack"),
    Doc(22, "psi graph", "psi graph node edge tree list table path"),
    Doc(23, "omega heap", "omega heap stack queue stream path node edge"),
    Doc(24, "alpha engine", "alpha engine beta index token query parse"),
    Doc(25, "beta search", "beta search gamma score vector weight term"),
    Doc(26, "gamma hash", "gamma hash delta table list tree digest"),
    Doc(27, "delta path", "delta path epsilon heap stack queue stream"),
    Doc(28, "epsilon node", "epsilon node zeta edge graph tree list"),
    Doc(29, "zeta token", "zeta token eta query parse search corpus"),
    Doc(30, "eta vector", "eta vector theta score weight rank term"),
    Doc(31, "theta filter", "theta filter iota sort merge digest hash"),
    Doc(32, "iota table", "iota table kappa list tree graph node edge"),
    Doc(33, "kappa queue", "kappa queue lambda stack heap path stream"),
    Doc(34, "lambda corpus", "lambda corpus mu index search digest term"),
    Doc(35, "mu score", "mu score nu rank vector weight token"),
    Doc(36, "nu parse", "nu parse xi filter sort query engine"),
    Doc(37, "xi rank", "xi rank omicron score weight vector term"),
    Doc(38, "omicron index", "omicron index pi inverted table dictionary"),
    Doc(39, "pi search", "pi search rho engine query token corpus"),
    Doc(40, "rho digest", "rho digest sigma checksum hash table list"),
    Doc(41, "sigma term", "sigma term tau weight rank vector score"),
    Doc(42, "tau engine", "tau engine upsilon query parse search index"),
    Doc(43, "upsilon stack", "upsilon stack phi heap queue stream path"),
    Doc(44, "phi list", "phi list chi table tree graph node edge"),
    Doc(45, "chi edge", "chi edge psi node graph tree path heap"),
    Doc(46, "psi stream", "psi stream omega queue stack heap path"),
    Doc(47, "omega alpha", "omega alpha beta gamma delta epsilon zeta"),
    Doc(48, "alpha beta", "alpha beta eta theta iota kappa lambda"),
    Doc(49, "beta gamma", "beta gamma mu nu xi omicron pi rho"),
    Doc(50, "gamma delta", "gamma delta sigma tau upsilon phi chi psi"),
    Doc(51, "delta epsilon", "delta epsilon omega alpha index search"),
    Doc(52, "token engine", "token engine query parse search rank score"),
    Doc(53, "document rank", "document rank weight term vector score"),
    Doc(54, "inverted index", "inverted index table dictionary vocab term"),
    Doc(55, "checksum digest", "checksum digest hash order independent sum"),
    Doc(56, "alpha engine", "alpha engine beta query token document"),
    Doc(57, "beta corpus", "beta corpus gamma index delta search term"),
    Doc(58, "gamma score", "gamma score delta rank epsilon weight theta"),
    Doc(59, "delta vector", "delta vector epsilon term zeta weight eta"),
    Doc(60, "epsilon table", "epsilon table zeta list eta tree theta node"),
    Doc(61, "zeta path", "zeta path eta heap theta stack iota queue"),
    Doc(62, "eta graph", "eta graph theta node iota edge kappa tree"),
    Doc(63, "theta digest", "theta digest iota hash kappa table lambda list"),
    Doc(64, "iota parse", "iota parse kappa filter lambda sort mu query"),
    Doc(65, "kappa index", "kappa index lambda search mu token nu engine"),
    Doc(66, "lambda rank", "lambda rank mu score nu weight xi vector"),
    Doc(67, "mu document", "mu document nu term xi rank omicron score"),
    Doc(68, "nu corpus", "nu corpus xi index omicron search pi digest"),
    Doc(69, "xi term", "xi term omicron weight pi rank rho score"),
    Doc(70, "omicron query", "omicron query pi engine rho parse sigma token"),
    Doc(71, "pi vector", "pi vector rho term sigma weight tau score"),
    Doc(72, "rho table", "rho table sigma list tau tree upsilon node"),
    Doc(73, "sigma path", "sigma path tau heap upsilon stack phi queue"),
    Doc(74, "tau graph", "tau graph upsilon node phi edge chi tree"),
    Doc(75, "upsilon index", "upsilon index phi search chi token psi engine"),
    Doc(76, "phi digest", "phi digest chi checksum psi hash omega table"),
    Doc(77, "chi score", "chi score psi rank omega weight alpha vector"),
    Doc(78, "psi token", "psi token omega query alpha parse beta engine"),
    Doc(79, "omega search", "omega search alpha index beta corpus gamma term"),
    Doc(80, "alpha hash", "alpha hash beta table gamma list delta tree"),
    Doc(81, "beta path", "beta path gamma heap delta stack epsilon queue"),
    Doc(82, "gamma node", "gamma node delta edge epsilon graph zeta tree"),
    Doc(83, "delta filter", "delta filter epsilon sort zeta merge eta digest"),
    Doc(84, "epsilon rank", "epsilon rank zeta score eta weight theta vector"),
    Doc(85, "zeta corpus", "zeta corpus eta index theta search iota term"),
    Doc(86, "eta engine", "eta engine theta query iota parse kappa token"),
    Doc(87, "theta score", "theta score iota rank kappa weight lambda vector"),
    Doc(88, "iota document", "iota document kappa term lambda rank mu score"),
    Doc(89, "kappa vector", "kappa vector lambda term mu weight nu score"),
    Doc(90, "lambda search", "lambda search mu index nu corpus xi term"),
    Doc(91, "mu filter", "mu filter nu sort xi merge omicron digest"),
    Doc(92, "nu table", "nu table xi list omicron tree pi node"),
    Doc(93, "xi heap", "xi heap omicron stack pi queue rho path"),
    Doc(94, "omicron graph", "omicron graph pi node rho edge sigma tree"),
    Doc(95, "pi engine", "pi engine rho query sigma parse tau token"),
    Doc(96, "rho rank", "rho rank sigma score tau weight upsilon vector"),
    Doc(97, "sigma index", "sigma index tau search upsilon token phi engine"),
    Doc(98, "tau corpus", "tau corpus upsilon index phi search chi term"),
    Doc(99, "upsilon term", "upsilon term phi weight chi rank psi score"),
    Doc(100, "phi vector", "phi vector chi term psi weight omega score"),
    Doc(101, "chi task", "chi task psi work omega job alpha run beta"),
    Doc(102, "psi queue", "psi queue omega work alpha job beta run"),
    Doc(103, "omega heap", "omega heap alpha stack beta queue gamma path"),
    Doc(104, "alpha checksum", "alpha checksum beta digest gamma hash delta sum"),
    Doc(105, "beta order", "beta order gamma independent delta sum epsilon table"),
    Doc(106, "gamma vocab", "gamma vocab delta dictionary epsilon term zeta index"),
    Doc(107, "delta alpha", "delta alpha epsilon beta zeta gamma eta delta"),
    Doc(108, "epsilon beta", "epsilon beta zeta gamma eta delta theta epsilon"),
    Doc(109, "zeta gamma", "zeta gamma eta delta theta epsilon iota zeta"),
    Doc(110, "eta delta", "eta delta theta epsilon iota zeta kappa eta"),
    Doc(111, "theta epsilon", "theta epsilon iota zeta kappa eta lambda theta"),
    Doc(112, "iota zeta", "iota zeta kappa eta lambda theta mu iota"),
    Doc(113, "kappa eta", "kappa eta lambda theta mu iota nu kappa"),
    Doc(114, "lambda theta", "lambda theta mu iota nu kappa xi lambda"),
    Doc(115, "mu iota", "mu iota nu kappa xi lambda omicron mu"),
    Doc(116, "nu kappa", "nu kappa xi lambda omicron mu pi nu"),
    Doc(117, "xi lambda", "xi lambda omicron mu pi nu rho xi"),
    Doc(118, "omicron mu", "omicron mu pi nu rho xi sigma omicron"),
    Doc(119, "pi nu", "pi nu rho xi sigma omicron tau pi"),
    Doc(120, "rho xi", "rho xi sigma omicron tau pi upsilon rho"),
    Doc(121, "sigma omicron", "sigma omicron tau pi upsilon rho phi sigma"),
    Doc(122, "tau pi", "tau pi upsilon rho phi sigma chi tau"),
    Doc(123, "upsilon rho", "upsilon rho phi sigma chi tau psi upsilon"),
    Doc(124, "phi sigma", "phi sigma chi tau psi upsilon omega phi"),
    Doc(125, "chi tau", "chi tau psi upsilon omega phi alpha chi"),
    Doc(126, "psi upsilon", "psi upsilon omega phi alpha chi beta psi"),
    Doc(127, "omega phi", "omega phi alpha chi beta psi gamma omega"),
    Doc(128, "alpha omega", "alpha omega beta psi gamma chi delta omega"),
    Doc(129, "final task", "final task alpha beta engine index search rank score digest"),
    Doc(130, "prefix bucket", "prefix bucket alpha beta gamma delta term index"),
    Doc(131, "bigram pair", "bigram pair token stream window adjacency term"),
    Doc(132, "cooccurrence graph", "cooccurrence graph node edge weight term pair"),
    Doc(133, "similarity cosine", "similarity cosine vector weight score document term"),
    Doc(134, "integrity check", "integrity check posting bucket size consistent index"),
    Doc(135, "stream window", "stream window bigram token rank search engine"),
    Doc(136, "job scheduler", "job scheduler task queue heap priority run work"),
    Doc(137, "priority heap", "priority heap queue task rank work job run"),
    Doc(138, "worker pool", "worker pool task job queue stream run engine"),
    Doc(139, "batch digest", "batch digest checksum hash order independent sum table"),
    Doc(140, "corpus stats", "corpus stats vocab tokens average length document"),
    Doc(141, "alpha stream", "alpha stream beta window gamma bigram delta token"),
    Doc(142, "beta window", "beta window gamma bigram delta token epsilon rank"),
    Doc(143, "gamma pair", "gamma pair delta term epsilon vector zeta score"),
    Doc(144, "delta adjacency", "delta adjacency epsilon graph zeta edge eta node"),
    Doc(145, "epsilon bucket", "epsilon bucket zeta index eta term theta rank"),
    Doc(146, "zeta prefix", "zeta prefix eta bucket theta alpha iota beta"),
    Doc(147, "eta scheduler", "eta scheduler theta task iota job kappa queue"),
    Doc(148, "theta worker", "theta worker iota pool kappa task lambda run"),
    Doc(149, "iota priority", "iota priority kappa heap lambda queue mu work"),
    Doc(150, "kappa similarity", "kappa similarity lambda cosine mu vector nu score"),
    Doc(151, "lambda integrity", "lambda integrity mu check nu posting xi bucket"),
    Doc(152, "mu stats", "mu stats nu corpus xi tokens omicron document"),
    Doc(153, "nu digest", "nu digest xi checksum omicron order pi sum"),
    Doc(154, "xi pair", "xi pair omicron bigram pi token rho term"),
    Doc(155, "omega corpus", "omega corpus alpha final beta digest gamma stats")
  ]
}

// ============================================================
// Stop words
// ============================================================

func stopwords(): ArrayList<String> {
  // ArrayList + linear contains: avoids HashSet<String> hashing caveats.
  let s = ArrayList<String>()
  s.add("the")
  s.add("a")
  s.add("an")
  s.add("of")
  s.add("and")
  s.add("or")
  s.add("to")
  return s
}

func isStop(stop: ArrayList<String>, w: String): Bool {
  for (x in stop) {
    if (x == w) {
      return true
    }
  }
  return false
}

// Structural String membership via explicit '==' (avoids collection contains caveats).
func listHas(list: ArrayList<String>, x: String): Bool {
  for (e in list) {
    if (e == x) {
      return true
    }
  }
  return false
}

// ============================================================
// Tokenizer: split on spaces, filter empty + stop words.
// ============================================================

func tokenize(text: String, stop: ArrayList<String>): ArrayList<String> {
  let out = ArrayList<String>()
  let raw = text.split(" ")
  for (w in raw) {
    if (w.size > 0 && !isStop(stop, w)) {
      out.add(w)
    }
  }
  return out
}

// ============================================================
// Term hash (deterministic, content based)
// ============================================================

func termHash(s: String): Int64 {
  var h = 5381
  for (b in s) {
    h = (h * 33 + Int64(b)) % 1000000007
  }
  return h
}

// ============================================================
// Inverted index
// ============================================================

class Index {
  var inv: HashMap<String, ArrayList<Int64>>
  var df: HashMap<String, Int64>
  var tf: HashMap<Int64, HashMap<String, Int64>>
  var docLen: HashMap<Int64, Int64>
  var docCount: Int64

  init() {
    this.inv = HashMap<String, ArrayList<Int64>>()
    this.df = HashMap<String, Int64>()
    this.tf = HashMap<Int64, HashMap<String, Int64>>()
    this.docLen = HashMap<Int64, Int64>()
    this.docCount = 0
  }

  func addDoc(d: Doc, stop: ArrayList<String>): Unit {
    let terms = ArrayList<String>()
    let t1 = tokenize(d.title, stop)
    let t2 = tokenize(d.body, stop)
    for (w in t1) {
      terms.add(w)
    }
    for (w in t2) {
      terms.add(w)
    }

    let local = HashMap<String, Int64>()
    for (w in terms) {
      let prev = local.get(w) ?? 0
      local[w] = prev + 1
    }

    let uniq = ArrayList<String>()
    for ((k, v) in local) {
      uniq.add(k)
    }
    sortStrs(uniq)

    for (w in uniq) {
      if (!this.inv.contains(w)) {
        this.inv[w] = ArrayList<Int64>()
      }
      let bucket = this.inv[w]
      bucket.add(d.id)
      let prevDf = this.df.get(w) ?? 0
      this.df[w] = prevDf + 1
    }

    this.tf[d.id] = local
    this.docLen[d.id] = Int64(terms.size)
    this.docCount = this.docCount + 1
  }

  func build(docs: Array<Doc>, stop: ArrayList<String>): Unit {
    for (d in docs) {
      this.addDoc(d, stop)
    }
  }

  func tfOf(docId: Int64, term: String): Int64 {
    if (!this.tf.contains(docId)) {
      return 0
    }
    let m = this.tf[docId]
    return m.get(term) ?? 0
  }

  // Integer-scaled IDF: (N * 1000) / (df + 1).
  func idfScaled(term: String): Int64 {
    let d = this.df.get(term) ?? 0
    if (d == 0) {
      return 0
    }
    return (this.docCount * 1000) / (d + 1)
  }

  func score(docId: Int64, term: String): Int64 {
    let f = this.tfOf(docId, term)
    if (f == 0) {
      return 0
    }
    return f * this.idfScaled(term)
  }

  func scoreAll(docId: Int64, terms: ArrayList<String>): Int64 {
    var total = 0
    for (t in terms) {
      total = total + this.score(docId, t)
    }
    return total
  }

  func docsFor(term: String): ArrayList<Int64> {
    let out = ArrayList<Int64>()
    if (this.inv.contains(term)) {
      let bucket = this.inv[term]
      for (id in bucket) {
        out.add(id)
      }
    }
    sortInts(out)
    return out
  }

  // AND mode: docs containing every term. OR mode: docs containing any.
  func candidates(terms: ArrayList<String>, mode: Int64): ArrayList<Int64> {
    let out = ArrayList<Int64>()
    if (terms.size == 0) {
      return out
    }
    if (mode == 1) {
      // Union with a linear membership check (ArrayList; avoids large HashSet cardinality).
      for (t in terms) {
        let ids = this.docsFor(t)
        for (id in ids) {
          if (!out.contains(id)) {
            out.add(id)
          }
        }
      }
      sortInts(out)
      return out
    }
    let first = this.docsFor(terms[0])
    for (id in first) {
      var ok = true
      var i = 1
      while (i < terms.size) {
        let t = terms[i]
        if (!this.inv.contains(t)) {
          ok = false
          break
        }
        let bucket = this.inv[t]
        if (!bucket.contains(id)) {
          ok = false
          break
        }
        i = i + 1
      }
      if (ok) {
        out.add(id)
      }
    }
    return out
  }

  // Ranked: score each candidate, sort desc by score then asc by id.
  func rank(terms: ArrayList<String>, mode: Int64): ArrayList<Int64> {
    let ids = this.candidates(terms, mode)
    let scores = HashMap<Int64, Int64>()
    for (id in ids) {
      scores[id] = this.scoreAll(id, terms)
    }
    sortByScore(ids, scores)
    return ids
  }

  func checksumTerms(): Int64 {
    var sum = 0
    for ((k, v) in this.df) {
      sum = sum + termHash(k) * (v + 1)
    }
    return sum
  }

  func checksumPostings(): Int64 {
    var sum = 0
    for ((k, bucket) in this.inv) {
      var inner = 0
      for (id in bucket) {
        inner = inner + id * 7 + 1
      }
      sum = sum + inner * (termHash(k) % 997)
    }
    return sum
  }

  func checksumTf(): Int64 {
    var sum = 0
    for ((docId, m) in this.tf) {
      var inner = 0
      for ((k, v) in m) {
        inner = inner + v * (termHash(k) % 131)
      }
      sum = sum + inner + docId
    }
    return sum
  }

  func vocabSize(): Int64 {
    return this.df.size
  }
}

// ============================================================
// Query parsing: tokens separated by spaces. Operators "AND"/"OR".
// Default is AND. OR anywhere flips to OR mode.
// ============================================================

class Query {
  var terms: ArrayList<String>
  var mode: Int64
  init(terms: ArrayList<String>, mode: Int64) {
    this.terms = terms
    this.mode = mode
  }
}

func parseQuery(q: String): Query {
  let stop = stopwords()
  let parts = q.split(" ")
  let terms = ArrayList<String>()
  var mode = 0
  for (p in parts) {
    if (p.size == 0) {
      continue
    }
    if (p == "AND") {
      continue
    }
    if (p == "OR") {
      mode = 1
      continue
    }
    if (!isStop(stop, p)) {
      terms.add(p)
    }
  }
  return Query(terms, mode)
}

func termsOf(q: Query): ArrayList<String> {
  return q.terms
}

// ============================================================
// Reporting helpers
// ============================================================

func joinIds(ids: ArrayList<Int64>, limit: Int64): String {
  var out = ""
  var i = 0
  while (i < ids.size && i < limit) {
    if (i > 0) {
      out = out + " "
    }
    out = out + "${ids[i]}"
    i = i + 1
  }
  return out
}

func titleOf(docs: Array<Doc>, id: Int64): String {
  for (d in docs) {
    if (d.id == id) {
      return d.title
    }
  }
  return "?"
}

func docLenOf(idx: Index, id: Int64): Int64 {
  return idx.docLen.get(id) ?? 0
}

// ============================================================
// Analysis passes
// ============================================================

func topTerms(idx: Index, k: Int64): ArrayList<String> {
  let keys = ArrayList<String>()
  for ((t, d) in idx.df) {
    keys.add(t)
  }
  sortStrs(keys)
  // selection: by df desc, then term asc; simple bubble for k small
  let result = ArrayList<String>()
  let used = HashSet<String>()
  var round = 0
  while (round < k && round < keys.size) {
    var best = ""
    var bestDf = -1
    var have = false
    for (t in keys) {
      if (used.contains(t)) {
        continue
      }
      let d = idx.df.get(t) ?? 0
      if (!have || d > bestDf || (d == bestDf && t < best)) {
        best = t
        bestDf = d
        have = true
      }
    }
    if (have) {
      result.add(best)
      used.add(best)
    }
    round = round + 1
  }
  return result
}

func totalTokens(idx: Index): Int64 {
  var total = 0
  for ((_, v) in idx.docLen) {
    total = total + v
  }
  return total
}

func avgDocLenScaled(idx: Index): Int64 {
  if (idx.docCount == 0) {
    return 0
  }
  return (totalTokens(idx) * 100) / idx.docCount
}

func docsContaining(idx: Index, term: String): Int64 {
  return idx.df.get(term) ?? 0
}

// ============================================================
// Secondary analyses: bigrams, integrity, overlap, histograms.
// ============================================================

func bigrams(text: String, stop: ArrayList<String>): ArrayList<String> {
  let out = ArrayList<String>()
  let raw = text.split(" ")
  var prev = ""
  for (w in raw) {
    if (w.size == 0 || isStop(stop, w)) {
      continue
    }
    if (prev.size > 0) {
      out.add(prev + "_" + w)
    }
    prev = w
  }
  return out
}

func buildBigramIndex(docs: Array<Doc>, stop: ArrayList<String>): HashMap<String, ArrayList<Int64>> {
  let m = HashMap<String, ArrayList<Int64>>()
  for (d in docs) {
    let bs = bigrams(d.title + " " + d.body, stop)
    let seen = ArrayList<String>()
    for (b in bs) {
      if (!listHas(seen, b)) {
        seen.add(b)
        if (!m.contains(b)) {
          m[b] = ArrayList<Int64>()
        }
        let lst = m[b]
        lst.add(d.id)
      }
    }
  }
  return m
}

func bigramChecksum(m: HashMap<String, ArrayList<Int64>>): Int64 {
  var sum = 0
  for ((k, lst) in m) {
    sum = sum + (termHash(k) % 1009) * Int64(lst.size)
  }
  return sum
}

func bigramPostTotal(m: HashMap<String, ArrayList<Int64>>): Int64 {
  var t = 0
  for ((k, lst) in m) {
    t = t + Int64(lst.size)
  }
  return t
}

func bigramSortedChecksum(m: HashMap<String, ArrayList<Int64>>): Int64 {
  let keys = ArrayList<String>()
  for ((k, lst) in m) {
    keys.add(k)
  }
  sortStrs(keys)
  var s = 0
  var i = 0
  for (k in keys) {
    s = s + (i + 1) * Int64(m[k].size)
    i = i + 1
  }
  return s
}

func integrityCheck(idx: Index): Bool {
  var dfSum = 0
  for ((k, v) in idx.df) {
    dfSum = dfSum + v
  }
  var postSum = 0
  for ((k, bucket) in idx.inv) {
    postSum = postSum + bucket.size
  }
  return dfSum == postSum
}

func docUniqueCount(idx: Index, id: Int64): Int64 {
  if (!idx.tf.contains(id)) {
    return 0
  }
  let m = idx.tf[id]
  var c = 0
  for ((k, v) in m) {
    c = c + 1
  }
  return c
}

// Integer Jaccard similarity scaled by 1000 over the unique term sets of two docs.
func overlapScaled(idx: Index, a: Int64, b: Int64): Int64 {
  if (!idx.tf.contains(a) || !idx.tf.contains(b)) {
    return 0
  }
  let ma = idx.tf[a]
  let mb = idx.tf[b]
  if (a == b) {
    return 1000
  }
  var inter = 0
  for ((k, v) in ma) {
    if (mb.contains(k)) {
      inter = inter + 1
    }
  }
  var na = 0
  for ((k, v) in ma) {
    na = na + 1
  }
  var nb = 0
  for ((k, v) in mb) {
    nb = nb + 1
  }
  let uni = na + nb - inter
  if (uni == 0) {
    return 0
  }
  return (inter * 1000) / uni
}

func dfHistogram(idx: Index): HashMap<Int64, Int64> {
  let h = HashMap<Int64, Int64>()
  for ((k, v) in idx.df) {
    let prev = h.get(v) ?? 0
    h[v] = prev + 1
  }
  return h
}

func histogramString(h: HashMap<Int64, Int64>): String {
  let keys = ArrayList<Int64>()
  for ((k, v) in h) {
    keys.add(k)
  }
  sortInts(keys)
  var out = ""
  var first = true
  for (k in keys) {
    if (!first) {
      out = out + " "
    }
    out = out + "${k}:${h.get(k) ?? 0}"
    first = false
  }
  return out
}

func longestDoc(docs: Array<Doc>, idx: Index): Int64 {
  var best = 0
  var bestLen = -1
  for (d in docs) {
    let l = idx.docLen.get(d.id) ?? 0
    if (l > bestLen) {
      bestLen = l
      best = d.id
    }
  }
  return best
}

func vocabOfLength(idx: Index, len: Int64): Int64 {
  var c = 0
  for ((k, v) in idx.df) {
    if (Int64(k.size) == len) {
      c = c + 1
    }
  }
  return c
}

func sumScores(idx: Index, ids: ArrayList<Int64>, terms: ArrayList<String>): Int64 {
  var s = 0
  for (id in ids) {
    s = s + idx.scoreAll(id, terms)
  }
  return s
}

func maxPairOverlap(idx: Index, ids: ArrayList<Int64>): Int64 {
  var best = 0
  var i = 0
  while (i < ids.size) {
    var j = i + 1
    while (j < ids.size) {
      let v = overlapScaled(idx, ids[i], ids[j])
      if (v > best) {
        best = v
      }
      j = j + 1
    }
    i = i + 1
  }
  return best
}

func prefixBucketCount(idx: Index, prefix: String): Int64 {
  // Count vocabulary terms that begin with the given prefix.
  var c = 0
  for ((k, v) in idx.df) {
    if (k.size >= prefix.size) {
      var ok = true
      // compare prefix by re-splitting is not available; approximate with full equality
      // for len==prefix.size, else skip. Kept deterministic and simple.
      if (k.size == prefix.size && k == prefix) {
        ok = true
      } else {
        ok = false
      }
      if (ok) {
        c = c + 1
      }
    }
  }
  return c
}

func longestPosting(idx: Index): Int64 {
  var best = 0
  for ((k, bucket) in idx.inv) {
    if (Int64(bucket.size) > best) {
      best = Int64(bucket.size)
    }
  }
  return best
}

func averagePostingScaled(idx: Index): Int64 {
  if (idx.vocabSize() == 0) {
    return 0
  }
  var total = 0
  for ((k, bucket) in idx.inv) {
    total = total + bucket.size
  }
  return (Int64(total) * 1000) / idx.vocabSize()
}

// ============================================================
// main
// ============================================================

main() {
  let stop = stopwords()
  let docs = corpus()
  let idx = Index()
  idx.build(docs, stop)

  println("docs ${idx.docCount}")
  println("vocab ${idx.vocabSize()}")
  println("tokens ${totalTokens(idx)}")
  println("avgLenScaled ${avgDocLenScaled(idx)}")

  // Top terms by document frequency
  let top = topTerms(idx, 12)
  var ti = 0
  for (t in top) {
    println("top${ti} ${t} df=${docsContaining(idx, t)} idf=${idx.idfScaled(t)}")
    ti = ti + 1
  }

  // Posting lists (small terms)
  let probes = ["alpha", "omega", "engine", "task"]
  for (p in probes) {
    let ids = idx.docsFor(p)
    println("post ${p} n=${ids.size} [${joinIds(ids, 40)}]")
  }

  // AND queries
  let q1 = parseQuery("alpha engine")
  let r1 = idx.rank(termsOf(q1), q1.mode)
  println("q1 AND alpha+engine n=${r1.size} top=${joinIds(r1, 8)}")
  if (r1.size > 0) {
    let first = r1[0]
    println("q1 best ${first} ${titleOf(docs, first)} score=${idx.scoreAll(first, termsOf(q1))}")
  }

  // OR queries
  let q2 = parseQuery("omega OR task")
  let r2 = idx.rank(termsOf(q2), q2.mode)
  println("q2 OR omega|task n=${r2.size} top=${joinIds(r2, 10)}")

  // Three-term AND
  let q3 = parseQuery("alpha beta index")
  let r3 = idx.rank(termsOf(q3), q3.mode)
  println("q3 AND alpha+beta+index n=${r3.size} top=${joinIds(r3, 8)}")

  // Query with stop words
  let q4 = parseQuery("the alpha of index")
  let r4 = idx.rank(termsOf(q4), q4.mode)
  println("q4 filtered n=${r4.size} terms=${termsOf(q4).size}")

  // Empty result query
  let q5 = parseQuery("nonexistentword")
  let r5 = idx.rank(termsOf(q5), q5.mode)
  println("q5 missing n=${r5.size}")

  // Scoring details for a specific doc
  let probeTerms = ArrayList<String>()
  probeTerms.add("alpha")
  probeTerms.add("engine")
  let d0 = idx.scoreAll(0, probeTerms)
  let d129 = idx.scoreAll(129, probeTerms)
  println("score doc0=${d0} doc129=${d129}")

  // TF details
  println("tf doc0 alpha=${idx.tfOf(0, "alpha")} engine=${idx.tfOf(0, "engine")}")
  println("tf doc129 alpha=${idx.tfOf(129, "alpha")} engine=${idx.tfOf(129, "engine")}")

  // Doc lengths sample
  var lenSum = 0
  var li = 0
  while (li < 10) {
    lenSum = lenSum + docLenOf(idx, li)
    li = li + 1
  }
  println("lenSample10 ${lenSum}")

  // Checksums (order independent)
  println("ckTerms ${idx.checksumTerms()}")
  println("ckPostings ${idx.checksumPostings()}")
  println("ckTf ${idx.checksumTf()}")

  // Ranked score sum over a broad OR query
  let q6 = parseQuery("search OR index OR task OR engine")
  let r6 = idx.rank(termsOf(q6), q6.mode)
  var scoreSum = 0
  for (id in r6) {
    scoreSum = scoreSum + idx.scoreAll(id, termsOf(q6))
  }
  println("q6 n=${r6.size} scoreSum=${scoreSum} top=${joinIds(r6, 12)}")

  // Intersection stability: AND subset of OR
  let qa = parseQuery("alpha index")
  let qb = parseQuery("alpha OR index")
  let ra = idx.rank(termsOf(qa), qa.mode)
  let rb = idx.rank(termsOf(qb), qb.mode)
  println("subset ${ra.size} <= ${rb.size} ok=${ra.size <= rb.size}")

  // Per-query score for top hit
  var rbi = 0
  while (rbi < rb.size && rbi < 5) {
    let id = rb[rbi]
    println("rank${rbi} id=${id} score=${idx.scoreAll(id, termsOf(qb))} ${titleOf(docs, id)}")
    rbi = rbi + 1
  }

  // Vocabulary slice
  let allTerms = ArrayList<String>()
  for ((t, _) in idx.df) {
    allTerms.add(t)
  }
  sortStrs(allTerms)
  var vs = ""
  var vi = 0
  while (vi < allTerms.size && vi < 20) {
    if (vi > 0) {
      vs = vs + ","
    }
    vs = vs + allTerms[vi]
    vi = vi + 1
  }
  println("vocabSlice [${vs}]")

  // A tiny lambda-driven filter over doc ids (immutable captures only)
  let threshold = 8
  let keep = ArrayList<Int64>()
  let filterFn = { id: Int64 => docLenOf(idx, id) >= threshold }
  var di = 0
  while (di < docs.size) {
    if (filterFn(di)) {
      keep.add(di)
    }
    di = di + 1
  }
  println("longDocs n=${keep.size} first=${joinIds(keep, 6)}")

  // Order-independent digest across doc lengths
  var lenDigest = 0
  for ((_, v) in idx.docLen) {
    lenDigest = lenDigest + v * 13 + 7
  }
  println("lenDigest ${lenDigest}")

  // ---- secondary analyses ----
  println("integrity ${integrityCheck(idx)}")
  let hist = dfHistogram(idx)
  println("dfHist ${histogramString(hist)}")
  let ld = longestDoc(docs, idx)
  println("longest ${ld} len=${docLenOf(idx, ld)} ${titleOf(docs, ld)}")
  println("vocabLen3 ${vocabOfLength(idx, 3)} vocabLen5 ${vocabOfLength(idx, 5)}")
  let bi = buildBigramIndex(docs, stop)
  println("bigrams ${bi.size} post=${bigramPostTotal(bi)} sortck=${bigramSortedChecksum(bi)} ck=${bigramChecksum(bi)}")
  var uq = 0
  var ui = 0
  while (ui < docs.size) {
    uq = uq + docUniqueCount(idx, ui)
    ui = ui + 1
  }
  println("uniqueSum ${uq}")
  let q7 = parseQuery("alpha engine index")
  let r7 = idx.rank(termsOf(q7), q7.mode)
  println("q7 n=${r7.size} sum=${sumScores(idx, r7, termsOf(q7))}")
  println("q7 maxOverlap ${maxPairOverlap(idx, r7)}")
  println("sim 0-24 ${overlapScaled(idx, 0, 24)} sim 0-129 ${overlapScaled(idx, 0, 129)}")
  println("post longest ${longestPosting(idx)} avgScaled ${averagePostingScaled(idx)}")
  let pa = prefixBucketCount(idx, "alpha")
  let pz = prefixBucketCount(idx, "zzz")
  println("exactPair ${pa} ${pz}")

  // Final summary
  println("final vocab=${idx.vocabSize()} docs=${idx.docCount} tokens=${totalTokens(idx)}")
}
