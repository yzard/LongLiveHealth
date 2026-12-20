# Long Live Health

血检项目与导入结果的术语和关联约束以[血检领域模型](docs/blood-test-items.md)为准。

The product is named **Long Live Health**. The GitHub repository is `yzard/LongLiveHealth`; the working directory is `longlivehealth`. The new app uses the `dev.longlivehealth.ios` installation identity. Existing server accounts and health records are retained; install the new app and sign in again.

源码可见、可自托管的 health data center（健康数据中心）。目标是读取不同设备和平台的可用数据，统一整合、保存与导出，并提供辅助分析。项目采用 [MITNC-1.0 许可证](LICENSE)，完全没有硬件产品；没有公开接口、健康平台或文件导出通道的封闭设备不支持。

当前实现：Rust + SQLite `backend_api`、iOS 和 Android 客户端。API 内置血检 OCR 的页面预处理、提示词和结果校验；OCR 与 Analytics 共用 `[llm]` 配置，通过配置的模型名称调用推理服务。Long Live Health 只部署一个业务服务，不运行模型进程。

Android 测试版已可安装：共用 Swift 核心、应用状态和页面源码，iOS 保留原生 SwiftUI 风格。Android 模拟器已验证主要流程、双栏布局和 Health Connect；Z Fold 8 真机验收待进行。[Android 安装与构建](docs/runbooks/android.md)。[跨平台范围与验证进度](docs/architecture/android-parity.md)。

Web GUI 由 API 直接提供，并嵌入 API Docker 镜像。打开服务器根地址即可登录，浏览报告、原件、指标趋势与已同步的健康明细，运行服务器配置的血脂 AI 预设。报告导入、复核及健康平台读写由移动端完成。[网页使用与验证](docs/runbooks/webgui.md)。

新增每日概览、共享偏好、事件线、领域日志与回顾、睡眠会话和条件 SRI、设备趋势、呼吸计时、GPX/TCX 导入及带摘要清单的 v2 导出。[实施状态](docs/implementation-whoop-bevel.md)列出各工作包仍缺的内容，[本次验证](docs/validation/wellness-2026-10-06.md)记录证据。完整 WHOOP/Bevel 功能并集尚未实现。

已实现报告上传/识别/人工复核、可追溯趋势、健康原始数据归档、完整导出删除和默认关闭的个人血脂分析。SQLite 保存当前查询数据、OCR 回复、原件索引与同步断点；完整原件按来源保存到 `data/raw/<user>/<source>/`，不预建文件类型目录。主库使用 schema 9，草稿库使用 schema 3。启动时先检查两个数据库的版本。

PDF 保留逐页文字与图像证据；当前 17 项指标支持常见单位换算，原始数值、单位和参考范围与标准化结果分别展示。[补齐计划与状态](docs/implementation-document-units.md)记录实施顺序及剩余验收。

## 血检 OCR 与跨项目校验

新导入和重新扫描使用 `laboratory-page-v23`。模型抄录中英文报告的原始行并提出指标建议。后端核对证据，按页或整份报告的有效采集日期补全空日期，再保存待审核结果。只有用户提交后，结果才进入正式记录。[OCR 运维](docs/runbooks/ocr.md)

后端预定义了六组白细胞分类关系。每组的估算公式都是 **绝对计数 ≈ 白细胞总数（WBC）× 该类细胞比例 ÷ 100**，其中比例用报告上以百分数表示的数值。

| 绝对计数 | 对应比例 |
| --- | --- |
| 中性粒细胞 | 中性粒细胞 % |
| 淋巴细胞 | 淋巴细胞 % |
| 单核细胞 | 单核细胞 % |
| 嗜酸性粒细胞 | 嗜酸性粒细胞 % |
| 嗜碱性粒细胞 | 嗜碱性粒细胞 % |
| 未成熟粒细胞 | 未成熟粒细胞 % |

只比较同一页、同一采集时间及同一检验组中可唯一对应的结果，先把计数换算到同一单位。子计数超过 WBC 时，警告列出数值、单位和差值。有唯一对应的比例时，另列出计算式，并在差值落入报告显示精度的舍入范围内时说明舍入可能解释差异。原报告数值和单位照常保留。[关系定义](src/backend_api/laboratory_names.rs) · [后端校验](src/backend_api/laboratory.rs) · [API 契约](docs/api.md)

后端及合成部署测试通过。2026-10-02 的旧版完成 iOS 模拟器与 unsigned Release 构建。2026-10-06 新增界面目前仅完成 Swift 语法解析与可移植核心测试，尚未通过 Apple SDK 构建。真机、真实传感器/临床记录和真实报告准确性仍待验收，设备安装需要签名。[iOS 验证记录](docs/validation/ios-simulator-2026-10-02.md)。

- [后端启动](docs/runbooks/backend.md)
- [NAS 部署与共享 LLM](docs/runbooks/nas.md)
- [OCR 服务配置](docs/runbooks/ocr.md)
- [iPhone 构建与试用](docs/runbooks/ios.md)
- [API 契约](docs/api.md)
- [最新配置：OCR 必须启用](docs/reviews/2026-10-03-required-ocr.md)
- [凭据与 skills 约束](docs/reviews/2026-10-03-embedded-credentials.md)
- [服务端生命周期与全仓库审查](docs/reviews/2026-10-02-server-lifecycle-and-load.md)
- [设计与实施计划](docs/README.md)

- [2026-09-27 历史结构审查](docs/reviews/2026-09-27-structure-audit.md)
