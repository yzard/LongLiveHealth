# API v1 实现契约

验证模型响应时，固定脱敏输入和推理参数，分别记录模型输出、服务端校验和客户端展示结果。用缺失字段、冲突证据和未知引用测试失败路径。模拟响应只能验证接口行为。

血检项目与导入结果的术语和关联约束以[血检领域模型](blood-test-items.md)为准。

前缀 `/api/v1/`；除下载 GET 外均 POST。JSON 为 snake_case。`server/status`、`session/login` 无需会话；`session/refresh`、`session/revoke` 验证请求体中的续期凭据，其余需 `Authorization: Bearer <token>`。未列出的字段不接受，不能传 user_id。ISO 日期支持 `YYYY-MM-DD` 或带时区 RFC3339，健康明细时间为 Unix 整数秒；iPhone payload 同时保存原始小数秒。

API 同时通过 `GET /` 和固定 `/assets/{app.css,app.mjs,client.mjs,presentation.mjs}` 提供嵌入式 Web GUI；这些页面资源公开，数据读取继续使用上述认证。未知路由仍返回 JSON 404，不用网页覆盖 API 错误。[网页范围](runbooks/webgui.md)包括报告浏览、测量趋势、日志编辑、活动导入、导出和血脂分析。移动端负责导入化验报告和健康平台同步。

Android 安装包通过公开的 `GET /longlivehealth.apk` 下载（旧路径 `/downloads/longlivehealth.apk` 保留为别名）。文件来自后端 Docker 镜像中的固定 APK，不读取用户数据目录；响应包含 APK MIME 类型、文件长度和下载文件名。APK 不包含用户名、密码或登录会话。

| 组件/操作 | 请求 | 返回 |
| --- | --- | --- |
| server/status | {} | status、api_version、capabilities |
| session/login | username、password | token、expires_at、refresh_token、refresh_expires_at、refresh_after、user |
| session/refresh | refresh_token、next_refresh_token | 同 login；轮换访问和续期凭据 |
| session/revoke | refresh_token | revoked；即使访问 Token 过期也可撤销 |
| session/logout | {} | revoked |
| user/get | {} | user_id、username、is_admin、must_change_password |
| user/password/change | current_password、new_password | changed、sessions_revoked；成功后重新登录 |
| users/list | limit 1–100、after_id 可空 | users；仅 admin |
| users/create | username、password | 新用户；仅 admin，密码 12–1024 字节 |
| users/delete | user_id、confirmation（目标用户名） | user_id、cleanup_queued、sessions_revoked；仅 admin，不能删除 admin |
| user/delete | confirmation：当前用户名 | cleanup_queued、sessions_revoked |
| files/upload | multipart file，HEIC/HEIF 可另附 original；X-Upload-Id UUID | file、job、replayed |
| reports/list / jobs/list | limit 1–100、after_id 可空 | reports / jobs |
| files/{file_id}/download | GET | 原件流 |
| jobs/retry | job_id | 更新后的任务；仅 failed 可重试 |
| reports/get | report_id | report、context、observations、relation、pages、extraction_outputs 元数据、duplicate_candidates |
| reports/input/get | report_id、run_id、page | 完整页面证据，text_layer、词坐标、raw_bbox_xml、error_code；按用户归属鉴权 |
| reports/extraction/get | report_id、run_id、page、stage（当前为 ocr） | response_body、status_code、content 可空 |
| reports/submit | 见下方 | 新报告快照；可能附 analysis_trigger |
| reports/rescan | report_id、expected_revision、replace_results=true | job；删除该报告的全部旧结果和旧 OCR 输出，原件逐页重新提交 OCR。执行时重新读取当前指标名称和 LOINC。全份报告通过校验后发布新的 pending 结果，扫描中禁止编辑结果。失败时保留本轮诊断，旧结果不会恢复。 |
| reports/relate | report_id、expected_revision、preferred_report_id 可空、kind | updated |
| reports/delete | report_id、expected_revision | cleanup_queued |
| metrics/list | {} | metrics：metric_id/name/standard_unit |
| metrics/loinc/get | code（LOINC 代码） | official_name（字典中没有该代码时为 null） |
| metrics/rename | metric_id、name（1–256 UTF-8 字节） | metric_id、name |
| health/connect | platform、installation_id UUID | connection_id、platform、installation_id |
| health/sync | 见下方 | batch_id、replayed、total_records |
| health/coverage | {} | coverage、read_permission=unknown、total_records |
| exports/create | {} | export_id |
| exports/list | {} | exports，最近 100 项 |
| exports/delete | export_id | cleanup_queued |
| exports/{export_id}/download | GET | 当前 ready 的 ZIP；旧快照拒绝 |
| analysis/create | start_date、end_date、timezone | run_id；血脂全历史，健康上下文按所选日期 |
| analysis/list | {} | runs，最近 100 项；topic=lipid_risk |
| analysis/get | run_id | status、input、output、feedback、verification_status |
| analysis/retry | run_id | queued；仅 failed 可重试 |
| analysis/feedback | run_id、note | saved、verification_status |

## 复核

```json
{
  "report_id": "UUID",
  "expected_revision": 1,
  "context": {"fasting": true, "recent_exercise": null, "illness": null, "medications": null, "notes": null},
  "observations": [{
    "observation_id": null,
    "expected_revision": null,
    "status": "submitted",
    "payload": {
      "raw_name": "LDL Cholesterol", "raw_result": "120", "raw_unit": "mg/dL",
      "reference_range": "<100", "report_flag": "H", "sampled_at": "2026-08-01",
      "metric_id": "ldl_cholesterol",
      "source": {"page": 1, "quote": "LDL Cholesterol 120 mg/dL", "bounding_box": null},
      "notes": null
    }
  }]
}
```

新项 ID/修订为空；修改项必须带 observation_id 和 expected_revision。状态为 pending 或 submitted。context=null 表示不改背景；对象中的空值可以清除背景。一个请求事务执行，可只提交部分行；报告或行版本过期返回 409。bounding_box 是归一化 left/top/right/bottom；无法定位时为空，不伪造位置。

OCR 候选始终 pending、metric_id=null，不会自动提交。只有警告且所需字段齐全时，任务成功，相关页为 needs_review。无法解析的行会留下警告，其他有效行继续处理。缺少名称、结果或可用采集日期时，任务失败。完整提醒随回复保留。原单位和文本结果都保留；仅已提交、已映射、可比较且有采样日期的结果进入数值趋势。当前字典 17 项见 metrics/list（含 accepted_units、conversion_version）。API 使用 lab-units-v3 的指标专属注册表，支持常见质量浓度、血脂/血糖/肌酐摩尔浓度及 HbA1c IFCC→NGSP 的明确规则；不会让 OCR 换算。受控空格/大小写/微符号别名不改变原单位，未知单位不做模糊纠正。

reports/get 的 observations 含 interpretation（result/reference/version）：状态、明确原因、原单位及单位来源、标准单位、value 或上下界/包含性、显示文本和规则/来源。简单比较符/范围可换算边界但不会成为精确趋势点。参考范围显式单位优先，否则使用报告结果列单位并标记 unit_origin=observation；条件化/复杂范围保留原文，不生成假阈值。


重复候选只表示文件字节相同；独立上传仍保留。用户决定 duplicate 或 superseded 关系，被替代报告退出趋势。禁止关系链/环，解绑需要新的版本。

## 健康批次

```json
{
  "connection_id": "UUID", "batch_id": "UUID", "record_type": "steps", "coverage_status": "observed",
  "records": [{"record_id": "platform-id", "source_id": "source.bundle", "record_type": "steps",
    "start_at": 1785542400, "end_at": 1785542460, "version": 1, "deleted": false,
    "payload": {"value": 100, "unit": "count", "metadata": {}}}]
}
```

iOS 和 Android 分别使用 Apple Health 与 Health Connect，调用同一 health/connect、health/sync、health/coverage 协议。同步不限制记录条数或总字节数，客户端按字节大小分批，保持原批次重试语义。解析、校验、摘要和原始 envelope 编码在有界 CPU 执行域完成。原始 JSON 通过完整导出保留；浏览和图表查询读取 SQLite 的索引与投影。

同批次不同内容冲突；同记录同版本不同内容冲突；旧版本忽略；删除标记不能被更高版本旧上传覆盖。Apple 删除事件不知道 source 时用 `*`，仅删除事件可用。Apple Health 删除清除 SQLite 的可见投影，保留历史原件并追加带身份、版本的删除标记；其他导入类型仍清除对应原件。

完整 envelope 保存到 raw/<user>/apple_health 或 raw/<user>/google_health；SQLite 只保留查询投影和原件索引。iOS payload.raw_archive 是 HealthKit 可读样本的 secure archive/base64，FHIR 与专门查询的序列另保留。服务端允许其他原始字段，不要求每种类型都能聚合。

Mixed batches use `coverage: [{"record_type":"heart_rate","status":"observed"}]`
instead of top-level `record_type` and `coverage_status`. Every record retains its
own type, which must appear in coverage. Status is observed, no_visible_samples,
error, or unsupported; it describes the query, not HealthKit read authorization.
The server accepts the shipped single-type wire format for installed clients and
previously persisted pending requests. Mixed records and coverage commit in one
transaction and share one replay identity.

The iOS client batches records across type boundaries, including snapshots, with
an 8 MiB encoded-record JSON target (request metadata adds overhead). There is no
record-count ceiling. A single record larger than the target is sent intact, and
the final partial block is sent too. Read paging is independent: ordinary anchored
queries read 1,000 samples; routes, ECG and heartbeat series read one sample.
Ordinary blocks pipeline preparation and upload; series blocks upload before the
next read to reduce peak memory.
Before upload the client persists the entire request and every affected anchor or
snapshot update; those updates commit only after acknowledgement. A page split
across blocks attaches its cursor only to the block containing its final record.
A pending block replays after partial local checkpoint failure. Hidden or absent
samples never imply deletion.

日聚合版本 health-daily-v2，分析快照引用同一版本。支持 heart_rate/resting_heart_rate/hrv_sdnn/steps/sleep/workout/active_energy/basal_energy。热量以 kcal 按来源累加，跨日区间按时长比例分配。数量类型严格检查单位；前 3 项为样本均值，步数按区间重叠比例分配，睡眠/运动为同来源区间并集。每个来源分别输出；没有数据时无条目或 value=null，不能当作零。每个 day/source 的 sample_count 是实际参与计算的记录数；source_record_count 是该日来源候选数，excluded_sample_count 是未参与数。value_status 为 available/missing/numeric_overflow；后两种 value=null。非数值、错误单位、不适用睡眠类别及无重叠区间不进入计算，原始载荷仍完整归档。最多 367 天、50,000 条候选明细，超限明确失败而非截断。

## 限制和错误

上传每个 part 默认最大 20 MiB、100 页、4000 万像素，最多两次并发上传。通常仅 file，PDF/PNG/JPEG 按内容解析。HEIC/HEIF 使用 file=JPEG 识别副本、original=原文件（该顺序）；后端校验 original 的 MIME/ftyp 容器头，尚不解码整个 HEIC。其他附加字段拒绝。两份字节分别有摘要；相同上传 ID 携带不同原件、处理摘要或文件名返回 409。

file.relative_path 指向 raw/<user>/<source>/<file>.<extension> 原件；原件名称、content_type、sha256、byte_count 均描述原件。HEIC 的 processing_path/processing_sha256 描述 derived 下 JPEG；其他文件这两个字段为空。download 始终返回原件。相机扫描每页 PNG 独立上传，当前每页对应一份报告。

extraction_outputs 保存每个阶段最终接收的 UTF-8 HTTP 回复（上限 8 MiB），成功或解析失败均可取回；不包括网络失败时不存在的正文、超限正文和中间自动重试回复。已解析 content 与完整 response_body 分开保存。报告元数据列表不加载完整回复正文；读取单个回复及导出均检查用户归属。

导出 manifest.version=1：表 JSONL（当前记录、原件索引、OCR 回复及当前人工复核结果）、辅助 CSV（含标准化结果/参考区间/状态/规则版本），extraction_inputs.jsonl 收录每页证据，以及按数据库 relative_path/raw_path 收录的有效原件；ZIP 使用 raw/<user>/<source>/<file> 路径。Apple Health 已删除记录的旧原件和删除标记仍包含在归档中，但不作为可见指标；其他类型已删除内容不再导出。

列表按 ID 游标，不保证多请求期间新增数据的快照；趋势最多读取 10,000 条已提交结果，超限明确报错。iPhone 可比较两项指标，图表使用各自尺度；API 保持独立 metric_id/unit。

上传校验/摘要、大载荷编解码、PDF 证据处理与 ZIP 使用共享两个 CPU 槽；HTTP 请求无法准入返回 429，不累积无限重 CPU 队列。取消后正在运行的阻塞闭包继续持有槽位和临时文件使用权；服务停服等待它们结束，再清理临时文件。

领域错误 `error.code/message`：400、401、404、409、413、429、503；内部细节隐藏。框架 JSON/方法拒绝可能返回框架正文，客户端以状态码兜底。模型、文件路径、凭据不允许出现在错误或访问日志中。

## 后端 OCR

手机通过报告接口上传原件、读取提取证据并提交审核结果。后台任务调用共享推理服务。模型回复中的 `metric_id` 是建议；后端核实后将它写入待审核行的 `ocr_metric_candidate`。行的 `payload.metric_id` 在用户关联项目之前为空。[OCR 运维](runbooks/ocr.md)

## Wellness and open file import

All routes below require the current user's Bearer session. Source data remains in the health archive, with original-file and export coverage.

`POST /api/v1/wellness/day` accepts `date` (`YYYY-MM-DD`), `timezone` (IANA name), and `source_priority` (metric names mapped to ordered source IDs). The response includes six metrics, their source alternatives, history, coverage, and archive revision. A source ID combines its platform and producer. Multiple available sources require a choice. Missing data remains null. Personal comparisons require 28 earlier valid days from the same source within 42 days. These comparisons describe data. They do not estimate disease risk.

Internal daily aggregation version `wellness-day-v6` returns `combined` step history: disjoint intervals add; overlaps select Apple Watch, other wearables, unknown sources, then phones. Equal-rank sources use stable source-key ordering; samples within one source keep their summed values. Partial samples are prorated by duration, since individual step timestamps are unavailable. Cached daily views with older algorithm versions are recomputed.

`POST /api/v1/wellness/sources` accepts `{}`. The response lists visible source and type combinations, record counts, and timestamp ranges. An empty range does not establish denied permission.

`POST /api/v1/wellness/entries/save` accepts `record_id` (UUID), `version` (positive integer), `batch_id` (UUID), `at` (Unix seconds), `timezone`, and `entry`. The entry contains `kind` and `content`. Supported kinds are `journal`, `training`, `nutrition`, `cycle`, `body`, `blood_pressure`, and `breathing`. Field definitions and units are in `src/backend_api/wellness/entries.rs`. Unknown fields and invalid units fail the request. Optional numeric fields accept null. Training calculations use CR10 effort and minutes. External training volume remains separate for each exercise.

`POST /api/v1/wellness/entries/list` accepts `start_at`, `end_at`, and nullable `kind`. The start is inclusive and the end is exclusive. The range cannot exceed 366 days or 1,000 entries. A larger result requires a shorter range. Each result includes the original entry, revision, source, and applicable calculation.

`POST /api/v1/wellness/entries/delete` accepts `record_id`, `version`, `batch_id`, and `kind`. Deletion removes the entry's archived revisions and prevents later uploads from restoring it. Independent backups remain outside the deletion scope.

`POST /api/v1/wellness/import/gpx` accepts `filename` and `xml`. The parser accepts UTF-8 GPX 1.1 with its standard namespace, timed track points, and increasing timestamps. The file cannot exceed 4 MiB or 50,000 points. The HTTP JSON body cannot exceed 5 MiB. DTDs are rejected. The archive retains the XML text and SHA-256 digest. Distance uses consecutive points within each segment. Elapsed duration includes pauses and gaps. It is not active exercise duration. FIT is not supported yet. TCX has a separate endpoint below.

Manual entries use `manual:longlivehealth`. GPX records use `file_import:gpx-1.1`. TCX records use `file_import:tcx-2`. Their raw envelopes use `raw/<user>/longlivehealth`, `raw/<user>/gpx`, and `raw/<user>/tcx`. Public Health sync endpoints cannot write these reserved connections. The initial schema supports these platforms. The database schema uses version 7; the export format uses version 1. No historical migration or compatibility path exists.

`POST /api/v1/wellness/import/list` accepts nullable `after_id` and returns up to 100 imports with `next_after_id`. The list omits XML bodies. `POST /api/v1/wellness/import/delete` accepts `record_id`, `source_id`, and `expected_version`. Deletion invalidates affected analysis and exports, removes archived revisions, and schedules original-file cleanup. Reimporting the same deleted content fails. Uploading identical content under another filename retains the first original.

`POST /api/v1/wellness/sleep` accepts `start_at`, `end_at`, and `timezone`. The interval cannot exceed 90 days. Results keep each source separate and include original stage intervals with record IDs and revisions. A 90-minute gap separates groups. This engineering threshold does not classify main sleep or naps. In-bed evidence is required for efficiency. Missing, conflicting, and truncated sessions do not produce a complete sleep duration. This endpoint does not infer wakefulness from gaps.

Manual edits require the next version. A stale version or a change of entry type returns a conflict. A repeated identical version remains safe to retry. An entry list is also limited to 4 MiB of stored payloads. A daily metric that exceeds the existing query budget reports `query_limit_exceeded`; other daily metrics remain available.

### 来源趋势、偏好和回顾

所有接口使用 POST 和当前账户鉴权。

`wellness/preferences/get` 返回 `version` 与 `preferences`。`wellness/preferences/save` 接收 `expected_version`、UUID `batch_id` 与完整偏好。偏好包含 `source_priority`、`favorite_metrics` 和可空 `sleep_target_minutes`。收藏为空时显示全部六类指标。睡眠目标是用户指定值，不是生理需求估计。偏好进入手动来源的修订、导出和删除流程。过期修改返回冲突。

`wellness/timeline` 接收 `start_at`、`end_at` 与可空 `cursor`，最多 31 天，每页 200 项。范围包括报告上传、原睡眠区间、运动与手动领域记录。报告时间是上传时间。将返回的 `next_cursor` 原样用于下一页。账户数据修订变化时必须从第一页重新读取。

`wellness/review` 接收 `start_at`、`end_at` 与 `timezone`。它使用手动日志的 366 天、1000 项与 4 MiB 限制，返回每日已记录合计、缺项数量、配对测量与窗口力量纪录。没有日志的日期不补零。宏量完整只表示已有日志中的字段齐全。力量纪录按动作名称与重复次数分开，不预测 1RM。结果包含输入 ID/版本、算法版本与账户修订。

导出 v2 的 `members` 对除 `manifest.json` 外的每个成员记录 SHA-256 和字节数。`table_counts` 记录各表行数，`table_columns` 记录 SQLite 列结构，`database_schema_version` 为 9。清单未签名。修改清单和全部内容后重算摘要，仍不能据此证明真实性。独立读取器支持 v1 和 v2。v2 还保留命名血检项目、草稿的 OCR 修订号以及 HEIC 原件的处理 JPEG。

`wellness/import/tcx` 接收与 GPX 相同的 `filename` 和 UTF-8 `xml`。单文件支持一个 TCX v2 Activity，最多 4 MiB、1000 圈和 50000 点，覆盖不超过七天。不要求 GPS，因此可保留室内训练。使用来源圈次距离，来源计时与经过时间分开。保存心率、踏频、海拔、位置及完整原 XML。扩展字段仍保留在原 XML，不声称全部已标准化。依据 [Garmin TCX v2 schema](https://www8.garmin.com/xmlschemas/TrainingCenterDatabasev2.xsd)。导入列表包含 `source_id`。删除请求必须同时提交 `record_id`、`source_id` 和 `expected_version`。

呼吸日志的 `breaths_per_minute` 可空。网页和 iOS 的五分钟呼吸引导记录实际前台计时时长，用户点击保存后才写入日志。没有传感器测量时频率保持 null，计时不会生成压力或恢复评分。

`wellness/sleep/regularity` 使用 `start_at`、`end_at`、`timezone`。窗口必须是七个连续 24 小时，开始时间对齐到整分钟。按来源在 UTC 分钟起点读取明确睡眠/清醒区间，比较相隔 86400 秒的状态。每个来源必须有 10080 个已知状态且同时存在睡眠与清醒。任何未知状态或冲突都返回 null。卧床不是清醒。夏令时切换不会把 24 小时改为本地日长。最多读取 50000 条区间、64 个来源。返回全部输入 ID/修订、窗口、算法版本、覆盖和账户数据修订。


`training_day` 手动日志接收 `status`（`rest` 或 `all_sessions_logged`）与 `note`。日期由记录时间和记录时区决定。训练回顾的 `training` 返回最后 7／28 个已结束本地日历日。仅明确休息日计零；所有训练均填写努力分且确认记录完整，才视为完整训练日。不同记录时区的确认不套用，冲突确认保持未知。窗口缺完整日期时，`total_load_au` 与 `daily_mean_au` 为 null，`observed_sum_au` 单独展示已有记录。

`sleep_correction` 包含 `source`、`session_start`、`session_end`、`classification`、可空 `corrected_asleep_minutes`、`basis_revisions` 和必填 `note`。记录时间必须等于会话开始时间。分类为 `main_sleep`、`nap` 或 `unclassified_session`。会话最多七天，最多引用 1000 条记录。人工估计不能超过会话时长。睡眠页面将人工时长单列，保留设备分期、原时长和效率。来源修订或会话范围变化后显示 `stale_basis`，多个修正显示冲突。修正不生成分钟状态，不改变 SRI。

导出清单的 `field_dictionary` 包含第一版字段语义。校验器要求其表和列集合与 SQLite 列字典一致。字典解释归属、时间、修订、单位和缺失规则；供应商未标准化字段保持原始载荷。

### 扩展领域接口（schema v1）

以下路径均以 `/api/v1/` 开头，使用 POST、当前账户鉴权和修订一致性检查。未知字段被拒绝。

| 路径 | 请求和行为 |
| --- | --- |
| `wellness/library` | `kind` 为 exercise、workout_template、food、recipe、nutrition_goals、reminder 或 memory。返回最多 1000 条当前记录，受 4 MiB 限制，不受日期窗口限制。 |
| `wellness/food/portion` | 接收 `basis`（record_id、version、amount、unit）和 `meal`。food 使用 g，recipe 使用 servings。返回营养素、缺项与来源快照，供人工确认后保存。 |
| `wellness/nutrition/day` | `date` 与 `timezone`。返回已有摄入、缺值计数及用户目标。重复同时间目标不自动选取。 |
| `wellness/reminders` | 指定时间窗口返回提醒的本地时间发生项，最多 31 天。静默时段抑制通知。不存在的夏令时时刻明确标记，重复时刻只取首次。 |
| `wellness/records/list` | `kind` 为 ecg、clinical 或 Browse 目录中的记录类型。`after` 为可空 `{at, platform, source_id, record_id}` 游标。每页 50 项，按时间降序返回，并用来源及记录标识稳定处理同一时间的记录。 |
| `wellness/records/get` | `platform`、`source_id`、`record_id`、`sample_offset`。每页最多 5000 个原始 ECG 或训练样本。返回 FHIR JSON、来源分类、同来源关联记录或训练圈段摘要。 |
| `wellness/coach` | `question`、`date`、`timezone`、`style`、可空 `prior_run_id`、`allow_drafts`。分析提供者必须启用。按来源证据生成问答，通过原分析任务接口读取。 |
| `wellness/import/fit` | `filename` 和 `data_base64`。最多 4 MiB 原始字节、50000 个定义/数据消息、一个 Activity Session、七天时长。强制 CRC 校验。原字节、摘要、全部解码消息及来源单位保留。 |
| `wellness/report` | `start_date`、`end_date`、`timezone`。首尾日期都包含，最多 366 天。返回六类按来源分开的日序列、中位数、缺失天数和手动记录。超量来源指标明确标记。 |
| `wellness/diet` | `date`、`timezone`。返回含当天的 1、7、28 日 HEI-2020。每个日期必须有一份完整、适龄的确认评估。重复评估、缺日或缺字段停止该窗口总分。 |
| `wellness/meal-glucose` | `start_at`、`end_at`、`maximum_gap_seconds`。最多七天。返回分来源血糖与同时段餐食/训练事件，不推断因果或生成餐食评分。 |
| `wellness/meals` | `start_at`、`end_at`。返回膳食计划及按食谱快照计算的购物克数。跳过的计划不计入购物。不同来源或营养快照不合并。 |

训练日志必须提供 `ended_at`、`paused_minutes`、`duration_basis` 和可空 `rpe_answered_at`。`duration_basis` 为 elapsed_including_pauses 或 active_excluding_pauses。日志时间表示训练开始。起止时差必须符合所选时长口径。提供 CR10 努力分时必须记录回答时间，不能早于训练结束。

`nutrition` 的 `micronutrients` 为必填对象，缺项保持未知。可空 `origin` 保留来源记录版本、分量及食品/食谱快照。当前不把外部食品数据库内容自动当成已确认摄入。

`diet_quality` 保存 `totals`、`source`、`complete_day`、`age_two_or_older` 与 `note`。14 个输入键和单位见 `wellness/diet.rs` 的 `KEYS`。杯、盎司和茶匙均为食物模式等价值，不能使用普通重量替代。`meal_plan` 保存 `recipe` 快照、`planned_servings` 和 planned/skipped `status`。实际摄入另存 nutrition。

Coach 输出只允许引用输入提供的证据 ID。可审阅草稿限制为训练计划、营养目标和提醒。系统拒绝未请求的草稿及其他写入类型。删除记忆会清除过期分析快照，不再用于后续对话。最多保留八轮先前对话，完整输入受 512 KiB 限制。

`wellness/food/lookup` 接收数字 `barcode`（8–14 位），只把条码发送给 Open Food Facts。它固定使用官方 HTTPS 地址，禁止重定向，响应最多 512 KiB，超时 15 秒。返回未保存的 food 草稿。用户必须核对标签为每 100 克后，才能保存 `external_source.mass_basis_confirmed=true` 的食品。每 100 毫升不能自动视为每 100 克。缺失或非数值营养项不填零。保存后的 `external_source` 包含提供者、条码、读取时间及完整返回 JSON，随原始归档导出或删除。来源保留 Open Food Facts 与 ODbL 标识。查看[官方接口说明](https://openfoodfacts.github.io/openfoodfacts-server/api/)。

训练日与 7／28 日窗口拒绝合计不同 `duration_basis`，返回 incompatible_duration_protocols。单个训练仍保留。NN 记录的起止时长须与窗口末尾偏移一致，容差一秒；七日 lnRMSSD 中位数至少需要五个有效日。

内部日汇总按七个日历日分块读取。每块最多 50000 条记录，最终最多 10000 个来源日。返回结果前核对账户修订。该方式保留跨块睡眠和步数区间的日内截断语义。一个块超限仍返回明确限制错误。每日基线和长期报告复用此路径。

`cycle.context` 支持 cycle、pregnancy、postpartum、perimenopause 和 unknown。独立 `cycle_prediction` 条目保存 `start_date`、`end_date`、`generated_at`、`source`、`uncertainty`、`note`。日期使用 YYYY-MM-DD，区间最多 366 天。来源与不确定性说明必须填写，未知准确性也须明确写出。预测不转换为实际经期或排卵记录。


账号初始化与权限：API 首次启动创建 admin/admin；RESET_ADMIN_PASSWORD=true 在启动时重置 admin，撤销旧会话。登录和 user/get 的 user 信息包含 is_admin 与 must_change_password。必须改密码时，只能调用 user/get、user/password/change、session/logout；其余认证接口为 403/password_change_required。普通账号管理他人为 403/forbidden。改密码验证当前密码并以凭据版本和有效会话做原子更新。

wellness/entries/save 和 wellness/entries/delete 返回 record_id、sync 和 record。record 是操作后当前已存储记录（与 list 的行格式相同），已删除为 null；即使重放旧批次也返回当前状态，客户端按 record_id 局部更新，不靠关闭编辑器重新加载列表。

`health/sync`（包括重放）和 `health/coverage` 的 `total_records` 是当前用户所有连接中仍有效的 Apple Health / Health Connect 唯一记录总数，不是本次同步计数。重复批次、跨连接重传和同一记录修订不会增加总数；删除会减少总数。手工录入和文件导入不计入此数字。

### Unified metric history and report institutions

`POST /api/v1/metrics/history/get` accepts `{"metric_id":"ldl_cholesterol"}` for a metric from `metrics/list`. It returns `metric`, chronologically ordered `points`, `excluded`, `excluded_count`, and calculation/conversion versions. Each point has a stable `point_id`, `source_id`, `source_name`, `sampled_at`, `timestamp`, canonical `value`/`unit`, and original evidence. Report points also include `report_id`, `observation_id`, revision and filename; their source page remains in `original.source`. Apple Health points retain their record/provider identity and original clinical observation. Values from different sources are not summed or averaged.

Report review context accepts optional `source_name`: the clinic/laboratory/institution, such as Function Health. Nonempty names must be at most 160 UTF-8 bytes, without control characters; Apple Health is reserved for device archives. Imports select the file first; OCR fills missing title/source fields. The Report source button edits these fields after import. Existing reports without a name use their filename until a source is identified or entered. Upload retries preserve the same upload ID.

Report history includes only submitted observations and preserves existing duplicate/superseded-report exclusions and analyte-specific conversions. Apple Health includes active blood glucose quantity records and finalized/amended/corrected clinical FHIR Observations with recognized LOINC codes. Clinical components use their own codes/quantities and the parent collection date. Imported/issued timestamps do not replace missing collection dates. Unrecognized codes, unsupported clinical resources, non-final results, bounds and incompatible units remain archived and are reported as exclusions when relevant; they are not guessed from display labels. The clinical mapping uses a closed list of verified LOINC codes (reference: https://loinc.org/). It does not yet map every clinical code or FHIR resource format.

The read is user-scoped and applies current deletion state. A single history request is bounded by the existing 10,000-submitted-observation limit plus 10,000 applicable Health records / 32 MiB of projected clinical data. Exceeding a bound returns 413, never a silently truncated chart. Raw HealthKit binary archives are excluded from this query projection. Large archives that exceed these bounds require a subsequent paginated history implementation.


### Persistent mobile sessions

The mobile client renews at `refresh_after` (30 minutes under the default configuration).
The original login access TTL retains the configured value for existing web clients;
renewed access tokens last at most one hour. Refresh credentials expire after 90 days without
successful renewal. Password changes, resets, account removal/deactivation and logout revoke
both credentials. Schema 4 migrates existing sessions without extending or reviving them.

Before renewal, the client generates a 32-byte CSPRNG successor and atomically persists it
with the current refresh secret in Keychain. The server stores SHA-256 digests only. The access
secret is SHA-256 of the domain-separated string `longlivehealth-access-v1:<successor>`; its digest
is stored for authentication. A transaction swaps both secrets and keeps the previous access
credential valid for at most five minutes for in-flight requests. An identical predecessor /
successor pair is retryable after a lost response, including after the access expiry. A consumed
refresh credential presented with a different successor revokes that login. Older unknown
credentials receive 401. Refresh credentials are never accepted as API Bearer tokens.

`session/revoke` accepts the current or immediately preceding refresh credential so an offline
logout can revoke either side of a pending rotation when delivery succeeds. iOS local logout
is immediate; network revocation is best effort if the server is unreachable. No credential
is placed in a URL, log, UserDefaults, exported archive, or client diagnostic.


Apple Health same-version raw-archive variants: when the only difference is
`payload.raw_archive.data` in an `nskeyedarchiver-secure-v1` / `base64` envelope,
the API retains a raw revision under the same logical record identity. Every
other field must match, including times, source metadata, decoded values, series
and archive format. Unique record totals do not increase. Exact retries remain
idempotent; different structured content without a source version still returns
409. Health Connect and manual-entry version rules are unchanged.

Metric history v2 scopes `excluded` / `excluded_count` to observations identified as
the requested metric. Unmapped, unreadable and unsupported clinical resources are
reported separately in `unassigned_clinical_records` / `unassigned_clinical_count`;
they are not evidence of missing points for any particular metric. Raw archives
remain unchanged. Lab conversion v4 recognizes `K/uL`, `x10(3)/uL`, `10*3/uL`
and `10*9/L` as count-unit aliases of `10^9/L`. UCUM count notation reference:
https://hl7.org/fhir/us/core/STU9/Observation-cbc-leukocytes.html .

`POST /api/v1/browse/catalog` returns the authenticated user's available categories and entries, including laboratory
items discovered from imported clinical Observations/components and submitted
report metrics. `metrics/list` includes the built-in and account-defined laboratory metrics and the account's Apple Health clinical metrics for report review.

`metrics/rename` saves the display name for an existing Blood Work metric in the account's Browse catalog. Apple Health and submitted report results continue to reference the same `metric_id`. `metric.loinc` in the history response lists the associated codes with `code` and `official_name` (null if the official LOINC release lacks the name).

Submitting an explicit report mapping records the printed LOINC for the selected metric when available. A code already assigned to a different metric produces a review error and preserves the original assignment. OCR jobs read the current names, units, IDs and LOINC associations from the account's catalog when they start.
Clinical identity uses LOINC (across providers), otherwise provider-scoped coding;
uncoded records retain individual identity rather than merging guessed labels.
Dynamic `clinical:<digest>` IDs are accepted by `metrics/history/get` only when
present in this user's archive. Clinical histories include `records` with original
values, dates, status and hospital source, including text/bounded/preliminary
results. Dynamic numeric `points` require a final result, collection date, exact
finite value and explicit unit; unconverted units must be charted separately.
Raw archives and existing report conversions are not changed.

Clinical metric history normalizes closed unit aliases (including NG/mL, ng/mL,
count-per-volume spellings and mIU/L versus µIU/mL). It does not lowercase SI
prefixes or guess unknown conversions from similar values. Clinical `records`
and chart `points` share normalized values; each displayed clinical record has
`original_records` containing its retained observation payloads and IDs.
Exact numeric results coalesce only within a metric, source, collection time,
status, measurement codes, method and specimen when normalized values and units agree. Text,
bounds, missing dates and preliminary results remain separate. Raw archive
records are unchanged. `raw_record_count` and `record_count` distinguish raw
versus displayed records in the clinical browse catalog. Chart clinical points
carry `channel: Apple Health` and `original.clinical_observation`, so clients must
not append them again to the clinical historical list. Unit derivation version:
`lab-units-v5`.


Storage schema 8 and later keep Apple Health originals in `raw/<user>/apple_health/<category>.frames`.
Each frame is an unsigned 8-byte little-endian UTF-8 JSON length followed by the exact JSON bytes.
Updates and deletion markers append frames; account deletion removes the user archive.
Normal Apple batches validate conflicts once, write projections and original indexes in two bulk SQL statements, then flush each changed category once before committing.
Failed transactions leave at most an uncommitted tail, which the next writer truncates using the committed index.
The filesystem writer retains the SQLite transaction through cancellation.
`health_records` contains one current query projection and a pointer to its original.
`health_originals` is an original catalog (identity, path, frame offset, JSON length, received time); it contains no JSON
payload or historical values. It supports raw listing, export, deletion and orphan cleanup.
Detailed Apple sampling series, device metadata and opaque archives remain in originals;
specialty and HRV detail reads load the current original with existing response bounds.
A canonical semantic digest detects same-version structured conflicts, including changes
to omitted series. Opaque Apple archive encoding variants do not create duplicate files.
Report observations store only their current review; revision counters remain for concurrent
edit detection. The old history endpoint returns the current row for installed clients.

Reports are grouped by clinic/laboratory name, e.g. `raw/<user>/function_health/<file>.pdf`.
PDFs and images from the same source share that folder. Unnamed uploads use `raw/<user>/unassigned/`
until a source is saved. Directory names are sanitized independently from display names.
No source directories are pre-created. Only the current schema and user-first layout are supported.
The server retains complete raw originals. Startup accepts main versions 0, 8 and 9 and draft versions 0 through 3. It checks both versions before initialization.


Source aliases are stored in `wellness/preferences/get` and `wellness/preferences/save`
as `preferences.source_aliases`, a user-owned map of stable source keys to labels.
Health keys use `<platform>:<source_id>`. Named reports use
`report-source:<trimmed lowercase clinic name>`; unnamed reports use `report:<report_id>`.
`wellness/sources` returns a deduplicated `catalog` with `source_key` and original `name`.
Metric-history points and clinical historical rows expose `source_key` for the same lookup.
Aliases are 1–100 characters without controls; remove a map entry to restore the original
label. Save uses the existing preference version and batch ID, retains other preferences,
and rejects concurrent edits. Existing saved preferences have an empty alias map.
Aliases do not change source identities, raw paths, chart grouping, or deduplication.

Daily aggregation CPU chunks use bounded asynchronous admission: at most four waiting chunks, each waiting up to ten seconds for the shared CPU executor. Temporary contention with Health sync no longer immediately discards a daily summary with 429. Queue exhaustion or timeout still returns 429; upload admission remains bounded and fail-fast.


Numeric Browse responses include `chart_ranges` for H/D/W/M/6M/Y. Each range contains
source, unit, first/last sample times, display time, minimum, maximum and unique
sample count. Buckets are calendar-aligned minutes, hours, days, days, weeks and months,
respectively, using the chart timezone (UTC for clinical and daily views). Sources and incompatible units never merge.
Clients draw a vertical minimum–maximum bar, or one point for a single value.
Laboratory chart ranges combine exact numeric results with closed observed
intervals. A dated interval contributes one measurement and its converted lower
and upper bounds. Interval buckets omit a scalar mean. If the latest result is
an interval, its bounds appear as `latest_min` and `latest_max`.

`result_charts` contains available qualitative charts with `kind`, `unit`,
`ranges`, and `sources`. The binary chart uses separate positions for
negative and positive results in the same bucket. A printed None to Few result
establishes the two ordered labels for an ordinal chart. Units reported with
binary lab results remain on the original records. The chart uses the most
common explicitly reported unit if present.

Original point/history arrays remain available. Heart quantity-series subsamples
are indexed as compact `quantity_samples`, including their precise times.

Apple Health display-source renaming alone is an idempotent measurement replay.
The server restores the previous label and checks the full semantic digest before
accepting it; changed measured values, times or source identifiers still conflict.

Build 35 adds bucket `start_at`/`end_at`, latest sample values, and per-period
`chart_ranges.summaries` for range headers. `wellness/chart` requires an IANA
`timezone` and explicit period boundaries. Clinical and daily
summary charts keep their UTC date semantics. Half-year windows use Jan–Jun and
Jul–Dec. Week windows start Sunday; DST days retain their actual duration.

Browse daily charts use the metric’s canonical unit even when today has no selected value. Historical source alternatives remain visible without a preferred source. Workouts measures elapsed workout duration; Active Energy and Resting Energy show source-separated calorie totals.

Clinical histories always include `chart_ranges`, including `clinical:` metrics.
Exact decimal strings are accepted for chart construction. Hospital-specific exact
numeric results without a reported unit use `Not reported`, separated from known
units; no units are inferred. Text, thresholds and qualitative results remain in
`records` and are not converted to exact numeric points.

`wellness/history` accepts `record_type` and an IANA `timezone`, and returns a
complete source-separated daily metric (`history`, `unit`, `chart_ranges`, record
bounds and data revision). It uses the shared daily aggregation algorithms but is
not restricted to its 43-day baseline window. Queries are chunked and capped at
20,000 calendar days / 100,000 daily source rows; an excess returns an error, not
a truncated chart. Sleep includes only recorded asleep categories; in-bed-only
records remain in historical rows and do not become sleep duration.

### Complete Browse measurement periods

`POST wellness/chart` accepts `record_type`, `timezone`, `period` (`H`, `D`, `W`, `M`, `6M`, `Y`, `All`), `start_at`, and exclusive `end_at`. Calendar periods span at most 367 days. `All` uses the archive bounds instead of the supplied dates and groups measurements into up to 48 equal-duration time buckets per series. It streams every stored sample in the selected interval, including expanded heart-rate quantity samples and manual weights; it does not impose a sample-count cutoff. The response provides source-separated `chart_ranges`, global `first_at`/`last_at` navigation bounds, `samples_read`, `valid_samples`, `excluded_samples`, and `complete`. Unsupported units/values are counted explicitly. A concurrent archive revision causes a conflict instead of a mixed snapshot.

`POST wellness/measurements` accepts the same record type and interval, plus `offset` and nullable `expected_revision`. It returns up to 500 historical values and `next_offset`; null means the interval is exhausted. Subsequent pages must use the returned revision. Browse requests the selected period on demand and retains source filtering locally. Daily summaries use `wellness/history` with inclusive `dates: [start_date, end_date]` (at most 367 days); omitting dates or setting them to null loads the full daily history. Both modes return global first/last record timestamps for navigation; laboratory history retains explicit size-limit errors instead of silently truncating results. Sleep sessions accept selectable ranges up to 367 days.

### OCR report identity

Imports no longer require a source name. The `laboratory-page-v23` OCR response includes nullable `report_title` and `source_name`, identified from visible headings and organization branding. Missing or uncertain identity stays null. The source is the issuing organization, not the patient, metric, or generic report title. Each successful page fills only absent report context fields, using revision-checked review and existing original-file relocation. Retries do not overwrite populated fields. Titles allow 1–256 UTF-8 bytes; sources retain the 1–160-byte validation and reserved-name checks. Both fields remain editable. Report listings now include context for display.


### Report marker identity and review summary

Report observations include `resolved_metric_id`, derived from an explicit name/abbreviation catalog and compatible units when `payload.metric_id` is null. An explicit reviewed `payload.metric_id` takes precedence. Raw names, values, units and stored payloads are not rewritten. This read-time derivation applies to existing reports as well as new OCR candidates; only submitted observations enter trends. Unknown or ambiguous names remain unmapped. No fuzzy similarity, token deletion, or LLM-assigned metric IDs are used. Specimen qualifiers, percentages versus absolute counts, free versus total analytes, and routine versus high-sensitivity assays stay separate. Report review can override automatic matching by selecting a catalog metric.

The catalog now has 118 report metrics. Known clinical LOINC mappings additionally include ALT 1742-6 and AST 1920-8; unknown clinical codes still use their existing code-derived identity, never guessed from display names. References: https://loinc.org/1742-6 and https://loinc.org/1920-8. Not every clinical code is mapped to the report catalog.

The iOS report review header displays the total observation count and a direct Report source editor. Detailed page OCR text opens on demand. Response JSON decoding and report cache encoding run off the UI executor. Saving patches the current view; closing or cancelling an editor does not reload it.

### Report draft storage

OCR creates the first pending revision. Saving edits updates the same observation
ID and keeps it pending. Pending report observations are persisted in
`draft.sqlite`, separate from `database.sqlite`. Report metadata, raw-file indexes,
OCR evidence and job progress remain in the main database. `reports/get` and
`observations/history` combine the current records from both stores, preserving
observation IDs, candidate keys and optimistic revision checks. Charts and analysis
consume submitted observations only.

`reports/submit` applies report metadata and observation edits in one transaction. An observation with `status=submitted` commits the reviewed payload to the main
observation table. The Ready to Submit batch sends only pending results with a verified mapping and no current review issues, up to 2,000 per request. Needs Review results are submitted individually from their detail view. After commit, matching older drafts are removed. Reverting a result to pending first persists the draft, then removes the old official row. Cleanup is repeatable and runs at startup as well: a process
interruption between copying and cleanup cannot delete the sole durable copy.
Existing pending rows are moved into the draft store without re-running OCR. Previously rejected observations become pending, retain their payload and ID, and open in Needs Review.

When a submission adds a distinct LOINC to an existing metric, the server checks
the packaged official `MapTo.csv` for an unambiguous direct replacement. Codes
can also share a metric when the LOINC component, measurement property, time,
specimen and result scale match, the method differs, and the reported unit is
compatible with the metric. Each observation retains its original LOINC.
`metrics/list` and metric history list all codes associated with the metric.
Successful submissions that add links also return `updated_metric_loinc`, keyed
by metric ID, with the complete code list for each changed metric.

Review and submission use the same validation. An unverified association returns
400 with `loinc_mapping_unverified`, the report and database codes, their methods
and result scales, and the conflicting fields or units. The failed submission does
not change the report or its drafts.

A pending result saves an existing metric in `payload.metric_id`. With that ID
unset, `payload.unmapped_choice` can be `{"kind":"unmapped"}` or
`{"kind":"new","definition":{"name":"Example assay","standard_unit":"U/L"}}`.
Both choices suppress automatic mapping. Submitting a valid new definition in
the detail view creates its metric and submits the result in the same transaction. The response
includes `created_metrics` for any metrics created by the operation. OCR
suggestions remain in the evidence fields during review.

Account exports retain the same observations JSONL format and include both review
states. Restore routes pending rows directly to `draft.sqlite`. Filesystem
backups must include both SQLite databases and their active WAL files, or be taken
with the service stopped; `draft.sqlite` is persistent user data, not disposable tmp.


Medication dose source versions can be fractional numbers. For
`medication_dose_event`, the HTTP decoder accepts finite numeric versions >= 1,
retains the original version in the archived envelope and projection digest, and
uses the positive IEEE-754 bit pattern as an internal sortable SQLite version key.
This keeps fractional and integral dose revisions in one ordered domain without
truncating fractions. Other types retain their existing integer version contract.

Laboratory history returns all submitted report results in `records`, including results without a collection date or a plottable numeric value. `points` remains the chart-only projection. Each historical record retains its original payload, report link and source identity. Missing dates and values display as an em dash. OCR preserves each supported row date. A single validated page date fills undated rows. A page without a collection date can inherit the validated report date.

OCR completion requires a nonempty printed name, a valid collection date and a nonempty result for every nonadministrative result row. Text results such as Negative and Positive are valid. Missing or invalid required fields fail the extraction job; valid draft candidates and the complete provider output remain available for review. `reports/get.validation_issues` lists `page`, one-based `item_index`, `item_name`, `field` and `reason` for the latest OCR run. The iOS report shows these issues directly. This extraction check does not remove previously submitted incomplete records from historical values.

First imports and rescans both build the OCR prompt from the current Browse metric names and available LOINC codes, including account-specific laboratory mappings and names.

OCR preserves a separately printed local lab code as `payload.raw_lab_code`. It remains independent of LOINC and is optional for existing records. Subcount warnings compare rows from the same page, collection time and panel. When a unique percentage is available, the warning includes the calculated expected count, the difference and whether rounding could explain it.


## Unified mobile API surface

The complete current route-to-caller inventory is [Mobile API inventory](reviews/2026-10-31-mobile-api-inventory.md). Build checks reject routes without mobile callers (except the initial APK download) and mobile calls without routes. iOS and Android compile the same application and UI request code.

Blood pressure uses `HKCorrelationTypeIdentifierBloodPressure` through `wellness/chart` and `wellness/records/list`. The chart returns both components; the history returns paired values in each record. Systolic and diastolic remain valid synchronization record types, but are not separate public chart or history query types. Original record detail remains available through `wellness/records/get`. Reference guidance and assessments are included in the chart response; there is no separate reference lookup request.

Historical Values use newest-first order across both clients. Date-only collection dates retain their date precision, and undated results appear last. Complete laboratory records and additional plot points are merged before sorting; paginated specialty records use a descending time cursor.

### Integrated Insights

`POST /api/v1/insights/get` accepts `{ "timezone": "America/New_York" }` and returns six ordered `dashboard` cards (Sleep, Readiness, Vitals, Heart, Fitness and Cardiovascular Review), including preview evidence, sleep-stage intervals, descriptive baseline bands and methods, together with the authenticated user's cardiovascular review and training/recovery evidence, source/date provenance, missing inputs, references, computation time and data revision. PREVENT eligibility is checked before calculating a percentage. Recovery comparisons preserve source and HRV type. Risk context is saved through `wellness/preferences/save` in the `cardiovascular` object; unspecified values remain null. See [method and validation](reviews/2026-11-05-integrated-insights.md).

The separate behavior-association and HRV-window calculator endpoints have been removed. Archived derived outputs remain part of full-data exports.

The mobile tabs are Insights (launch default), Browse and Data. Overview and Trends pages and their public `wellness/day`, `wellness/trends` `trends/get` and `wellness/report` endpoints are removed. Insights retains normalized longitudinal evidence internally.
