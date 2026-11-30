# 设计文档索引（design_docs/）

冲刺期间产出的设计/分析文档归集，按批次分子目录。原始文件保留在各工作目录
（`.compat-run/`、GC 树 `docs/gc-wasmgc/`），此处为入仓快照；**活跃文档以工作目录版本为准**，
本目录在每个批次收官时同步快照。

## gc/ —— GC（WasmGC 迁移）轨道
| 文档 | 内容 |
| --- | --- |
| GC_BASELINE.md | GC 迁移基准：阶段 4-16 各步门禁/bench/安全网记录（活文档） |
| MIGRATION_MATRIX.md | 迁移完成度矩阵：类型/容器/派发 × 默认/--gc/proto 门控（阶段 15 初版） |
| PKG4_DESIGN.md | pkg4 拆步设计（ArrayList ref 载荷/Box$Any 起源） |
| STAGE5_IFACE_DESIGN.md | 接口类型 GC 表示三方案评估（胖指针/共同根/装箱） |
| STAGE6_IFACE_PROTO_CONCLUSION.md | 接口原型边界结论 + 7a-7d 拆步计划 |
| STAGE9_IFACE_IMPL_DECISION.md | struct/枚举实现者路线决策（装箱 vs 强制线性） |
| STAGE10-14_*.md | 阶段 10-14 交付记录（Any 盒接口载体 / itable 槽 / O(1) 派发 / 范围扩展 / GC 元组原型） |

## gc-planning/
| 文档 | 内容 |
| --- | --- |
| gc-research.md | GC 迁移前期调研 |

## batch-92/
| 文档 | 内容 |
| --- | --- |
| extended-s234-analysis.md | extended S2-S4 残差全量分类（63 分层样本 cjc 实测；包可见性 +237 优先级清单） |

## batch-96/
| 文档 | 内容 |
| --- | --- |
| std-residual-analysis.md | std 19 残差分类（1 真 fail + 18 宏终局 skip 的口径澄清） |

## batch-98/
| 文档 | 内容 |
| --- | --- |
| pkg-visibility-design.md | 包可见性/包 identity 语义层设计（S2 +102 落地依据；§2.2 包 identity 待落地） |

## batch-100/
| 文档 | 内容 |
| --- | --- |
| macro-subsystem-design.md | 宏子系统设计（语法面/展开时机/最小 @Derive 落地；@Test 族二期） |
| s3-s1-negative-analysis.md | S3 54 + S1 12 负例逐例分类（S3 全部=宏相关；a09_07/a03_083 口径矛盾存档） |

## analysis/ —— 早期分析（批次制前）
| 文档 | 内容 |
| --- | --- |
| conformance-remaining.md | 152 负例终局判定 + extended S1-S6 结构分类（S3 全景） |
| conformance-extended.md | extended 口径复杂主程序分类明细 |
