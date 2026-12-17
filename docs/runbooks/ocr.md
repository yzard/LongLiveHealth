# API 内置血检 OCR 与共享推理

Long Live Health 仅部署 backend_api 一个业务服务。上传的 PDF/图片仍先归档，持久化后台任务负责逐页渲染、文字证据、图像缩放、提示、模型请求、结构验证与草稿保存。用户点击 Submit 后，指标才进入正式库。没有独立 OCR HTTP 接口或 Python/GPU 容器。

## 验证页面提取

当前页面提示词为 `laboratory-page-v23`，源文件为 [laboratory.txt](../../src/backend_api/prompts/laboratory.txt)。固定页面图像、文字层、目录、模型和生成参数，对比同一组脱敏样本。检查跨栏、续行、定性结果和缺失日期。逐行核对原文引用与识别字段，单独检查目录关联，避免把结构校验通过当成内容正确。保留原有运行记录和版本号。

## 一份配置

API 使用 `--data-dir /data`，只读取 `/data/config.toml`。`[llm]` 包含共享 `/v1` URL、模型、内嵌 API 密钥、超时和生成参数；OCR 与 Analytics 使用同一个配置。`[extraction]` 只指定 OCR 输出 token 数和图像像素预算，没有第二套地址或密钥。`analysis_enabled` 控制可选的分析功能，OCR 始终可用。

Desk 实际模型配置为 `qwen3.8-flash-next-nvfp4`，API 为 `http://192.168.1.20:8080/v1`。其服务位于 `/home/zyin/dev/local_llm`，内部 Strata 端口 8081 不提供给客户端。模型加载、空闲卸载和显存管理由 local_llm 负责。切换 Desk 模型时，用 `GET /v1/models` 核对模型 ID，同步修改 NAS `/data/config.toml` 的 `[llm].model`。重启 API 后运行 `probe-providers`。

当前图像上下文 98,304 tokens；OCR 输出预算 16,384、图像像素预算 2,097,152，Analytics 输出预算 4,096，关闭 thinking 以输出严格 JSON。凭据在 API operator TOML 中内嵌，0600；不放入手机、镜像、环境变量、CLI 参数或单独密钥文件。模板只有空占位，不会自动制造无效的共享服务密钥。

## 调用与并发

后端使用 `laboratory-page-v23` 处理新导入和重新扫描的报告。系统消息包含提示词和 JSON Schema，用户消息包含页图像与文字证据。模型按原文抄录中英文结果、单位、参考区间和引文。Rust 校验页号、字段、日期证据和指标建议。模型服务是否强制执行 `response_format.json_schema` 仍待实测。[提示词](../../src/backend_api/prompts/laboratory.txt) · [JSON Schema](../../src/backend_api/prompts/laboratory.schema.json)

OCR 与 Analytics 在 API 内共用一个推理槽位，避免同时向大模型发出多项生成。普通浏览、上传、审核和同步不占用这个槽位。OCR 请求中的 CPU 图片处理进入已有后台 CPU 执行器，任务继续使用租约续期和取消机制；不因手机锁屏而丢失服务器任务。

每页归档保留完整的 `raw_response_body`、`content`、`model`、`engine` 和 `prompt_version`。截断回复、无效 JSON 或错误页号会导致该页提取失败。只有行对象的数组也可恢复，页面标为 `needs_review`。一行格式有误时保留可读取的其他行，并记录原始行号。无法核实的指标建议留待人工审核。缺少名称、结果或可用采集日期会产生逐项诊断。

## 构建与验证

`./build_docker.sh` 构建 Android APK 和 backend_api 镜像，检查通过后打上日期和 `latest` 标签。传入明确的测试标签只生成测试镜像。Desk 资源有限，构建前先 `systemctl --user stop local-llm.service`；构建完成后再启动服务并执行真实推理验证，不让编译与模型争用内存。

Docker 构建执行 Rust fmt、Clippy、单元和集成测试。`probe-providers` 使用唯一的共享配置发送合成文字探针。`tests/docker/unified_inference.py` 只针对带 `.synthetic-check` 标记的隔离 API 数据根，验证合成图片上传、采集日期、pending/submitted、真实 Analytics 及完整模型归档，不触碰生产库。

## 采集日期与复测

行或检验组印有采集日期时，后端核对日期原文。PDF 文字层非空时，页级采集日期的原文还须能在文字层中找到。页面只有一个通过校验的采集日期时，后端用它补全本页缺少日期的结果。首页所有已注明的行日期均与它一致时，它也成为整份报告的采集日期。后续页面没有独立日期时可以沿用它。有多个不同采集日期的页面保留空日期并提示复核。 年份核对只是初筛。例如，原文 `11/24/23` 中的日也是 `24`，因此 2024 年可能通过核对。确定年份仍需查看原件。

`ocr-extract` 使用与后台任务相同的 v23 提示、校验和日期补全逻辑。命令使用单独数据目录里的 `config.toml` 和内置指标库。每次运行按页顺序向标准输出写入 JSONL，一行包含一页的候选项、诊断和原始回复。请把结果写入仓库外的私有目录。离线评分器也可读取原有的 v22 和 v23 分页文件。

```bash
umask 077
out=/path/to/private-results/v23/report-id
mkdir -p "$out"
for k in 1 2 3; do
    longlivehealth --data-dir /path/to/eval-data ocr-extract --input /path/to/report.pdf > "$out/run-$k.jsonl" || exit 1
done
```

2026-10-30 的 Function Health 历史核查中，v3 在四页上遗漏 47 个采集日期，v4 在同四页恢复全部 47 个日期。另一轮 11 页隔离复测的 126 项日期均与报告相符。原件和当时的输出保存在忽略的 `build/ocr/function-date-audit/` 中。这些记录仅描述当时的版本。

要用真实模型验证日期，请先构建 release 版后端并安装 Pillow，再运行下列合成检查。样本含两个行日期、生日、报告日期和一项缺少日期的结果。

```bash
python3 tests/docker/collection_dates.py --data-dir /path/to/api-data
```

## Report rescan

Rescan deletes all existing result rows for the selected report, including submitted, pending, and manually entered results. It removes prior OCR outputs and preserves the report file and its metadata. Results disappear from Browse and charts as soon as the rescan is queued.

The worker builds a fresh prompt from the current account's metric names and available LOINC codes and sends each original page to the configured model. After extraction, validation, and duplicate checks, it publishes only new pending results from the completed run. The failed run's evidence remains available for diagnosis. A failed run leaves the result list empty. The original file can be rescanned again. The request includes `replace_results: true` after the user acknowledges deletion. The API returns 409 for stale revisions and result edits while a rescan is active.

Renaming a Browse metric preserves its ID. Previously reported metrics with a saved name retain their original identity, unit and known LOINC as selectable metric definitions. OCR sees the current display name and original printed name. A unique matching LOINC or the same original measurement identity supplies a pending mapping suggestion. A unit mismatch remains a review item.

Rescan release verification (2026-10-30): API image `report-rescan-20261030` deployed on NAS; Android Build 15 installed and packaged at `/longlivehealth.apk`; iOS Build 69 signed and installed. Rust checks passed with 199 tests and 2 pre-existing ignored tests. Both dedicated mobile action-row/cancel checks passed; no real report was rescanned during acceptance. The longer iOS `testLargeReportCountAndSourceEditing` passed the new action-row checks, report editing/confirmation and long scrolling, but failed at its final marker-editor tap (Cancel was absent); that broader editor check is not counted as passed. APK SHA256: `be5a2e91052d4d90b41f0d8af2979446da5f42a85955daa9f78ed2f7d2480c64`.

运行 `tests/docker/unified_inference.py` 实时合成检查时，使用 `--expected-model` 指定本次测试的模型。
