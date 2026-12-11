You are implementing the refactor described in docs/refactor_plan.md in ~/dev/longlivehealth (read it fully first, plus AGENTS.md and docs/blood-test-items.md). Apply the owner's coding skills in ~/.codex/skills (general-coding, refactoring, naming-conventions, oop-code, project-structure, axum-server, restful-api-design, sql-coding, code-formatting, docker-build, add-modify-codebase; write-swift only if Swift is touched).

Owner's goals: simplify backend (src/backend_api) and web frontend (src/frontend), remove patch/workaround code and legacy branches, make the codebase concise and consistent, fix logic bugs, and move most OCR heuristic reasoning into improved LLM prompts / structured output (keep deterministic validation needed for correctness: unit conversion math, WBC cross-check, schema validation, identity rules from docs/blood-test-items.md).

HARD CONSTRAINTS:
- Existing iOS/Android client behavior and the mobile API contract (docs/refactor_plan.md "Mobile contract") must not change. Do not change production Swift code unless absolutely unavoidable (prefer none). Add the contract tests from stage 1 first.
- No SQLite schema migration or change that could endanger production data. If a stage would need one, skip that part and record why.
- Do not read, print or copy credentials/API keys (e.g. OCR/LLM keys in config files on this host or the NAS). For OCR evaluation use recorded/fixture responses and offline tests; if a live LLM eval would need credentials, skip it and record that.
- Do not push, do not run ./build_docker.sh without a test tag, do not touch the NAS, do not deploy.
- Do not weaken lint/test/security gates (clippy -D warnings, fmt, tests).

Execute stages 1 through 6 of the plan in order (stage 7 only the parts runnable on Linux without devices: e.g. ./build_docker.sh refactor-acceptance and tests/docker/deployment.py if feasible). After EACH stage:
1. Run: cd src/backend_api && cargo fmt --all --check && cargo clippy --locked --release --all-targets -- -D warnings && LONGLIVEHEALTH_LOINC_ARCHIVE=$HOME/dev/longlivehealth/dist/loinc/Loinc.zip cargo test --locked --release --all-targets ; and from repo root: node --test tests/frontend/*.mjs ; node --check src/frontend/*.mjs ; python3 tests/tools/test_mobile_api_contract.py ; python3 tests/tools/test_apple_catalog.py ; plus any stage-specific commands from the plan.
2. When green, git commit on main with a clear message (one or more commits per stage). Never commit failing state.
3. Append a line to /home/zyin/llh_refactor/PROGRESS.md: time, stage, commit hash, tests summary, notable decisions/skips.
If you resume and PROGRESS.md shows stages done, continue from the next stage.

For OCR (stage 5): write the new prompt + response schema, delete the Rust heuristics the plan lists once the replacement passes the offline evaluation on existing fixtures; produce an evaluation report (before vs after on fixtures; field-level accuracy where computable) at docs/validation/ocr-prompt-refactor-2026-11-26.md.

Also update docs (README/docs/api.md etc.) where behavior/structure changed, and at the end write a summary of what was simplified (with approximate line counts, e.g. git diff --stat 07ff4b7), bugs fixed, OCR changes, and anything skipped to /home/zyin/llh_refactor/IMPLEMENTATION_SUMMARY.md.
