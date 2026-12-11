You designed docs/ocr_v23_plan.md for Long Live Health (~/dev/longlivehealth, branch ocr-v23-evaluation, v23 prompt/schema/decoder implemented next to v22, see git log fdadf2a..HEAD). The first live run on a real Chinese annual-checkup report (report 04c9ffac, 4 pages, 58 ground-truth rows) shows v23 REGRESSING vs v22:
- collection_date accuracy 0.26 / 0.31 (v22: 1.0)
- reference_range 0.948 / 0.939 (v22: 1.0)
- run-2: one invalid page -> recall 0.845 (v22: 1.0); flag slightly better
- slower: median 100 s/page vs 78 s.
PRIVATE data (never commit, never print the API key in config.toml): /home/zyin/llh_refactor/ocr_eval/
- full/v23_iter0/04c9ffac-50f9-4547-b383-5cadfb0b4314/run-{1,2}/ (v23 raw replies, candidates, diagnostics)
- full/runs/v22/04c9ffac-50f9-4547-b383-5cadfb0b4314/run-{1,2}/ (v22 outputs)
- reports/observations.json (ground truth payloads), reports/reports.json, reports/*.pdf
- scorer: tests/docker/ocr_live_eval.py ; quick summary script /home/zyin/llh_refactor/ocr_eval/summarize.py <scores.json>
Diagnose precisely WHY v23 loses dates and reference ranges and why a page was invalid (compare raw model replies against the v22 ones and ground truth; check prompt wording, schema shape, decoder mapping, the date-fill step, output length/token budget, and v22 heuristics that v23 dropped but that were doing real work). Then design "Iteration 1": concrete edits to the v23 prompt text, schema and decoder (exact replacement text / diff-level instructions) that fix these without re-adding heuristic patch code unless it is a small deterministic validation. Also aim to make v23 not slower (shorter prompt/schema, fewer output fields). Append the diagnosis and Iteration 1 changes as a new section at the end of docs/ocr_v23_plan.md (modify no other file). Be economical: no subagents. Print a short summary.
