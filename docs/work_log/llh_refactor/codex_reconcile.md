Implement the one-time operator subcommand specified in docs/ocr_reconcile_plan.md (read it fully; it is the authoritative spec, written by the architect) in ~/dev/longlivehealth (Rust backend src/backend_api). Follow the user's skills in ~/.codex/skills (general-coding, refactoring, naming-conventions, project-structure, sql-coding, code-formatting, add-modify-codebase).
Notes:
- Pending rows live in draft.sqlite (see docs/api.md ~line 420-456); the preflight "pending draft has user edits" check and plan/apply must use the same Database methods the API routes use for reading/saving/submitting report observations (no raw SQL writes; at most one new read-only query constant as the plan says).
- The private decisions file format is described in the plan; a real example is at /home/zyin/llh_refactor/ocr_eval/reconcile/decisions.json (PRIVATE health data: read it to match the format, but never copy any of its values into the repo, tests or commits; tests must use synthetic data). Honour `default`/`alternative_fields` for owner_question rows (default keep_gold).
- Add the behavioural tests listed in the plan's Procedure step 1 (temp database, synthetic data).
- No schema change, no API/mobile contract change, no Swift change.
- Verify: in src/backend_api run `cargo fmt --check`, `cargo clippy --locked --release --all-targets -- -D warnings` and `LONGLIVEHEALTH_LOINC_ARCHIVE=$HOME/dev/longlivehealth/dist/loinc/Loinc.zip cargo test --locked --release --all-targets` (target dir build/backend_api/target as configured). All must pass.
- Commit on main with a clear message (include docs/ocr_reconcile_plan.md). Do not push, do not build docker, do not touch the NAS.
Print a short summary: files changed, tests added, gate results, commit hash.
