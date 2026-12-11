Read-only analysis task for ~/dev/longlivehealth (Long Live Health: Rust+SQLite backend_api with embedded web GUI src/frontend, Swift shared core/UI for iOS+Android via Skip, LLM-based blood-test OCR). DO NOT modify any file in the repository. Write your findings ONLY to /home/zyin/llh_refactor/codex_analysis.md.

Read AGENTS.md, README.md, docs/api.md, docs/blood-test-items.md, docs/runbooks/ocr.md and the code. Owner's coding skills: ~/.codex/skills (README.md lists them) — note which apply.

Produce, with precise file:line references:
A. Mobile API contract: every endpoint the Swift clients (src/shared, src/ios, src/android) call: method, path, auth, request body/multipart fields, response fields they decode, status codes they branch on. Compare with tests/tools/test_mobile_api_contract.py and backend tests; list contract gaps that need new tests.
B. Simplification candidates in src/backend_api and src/frontend: duplication, dead code, patch/workaround code, legacy compatibility branches, over-complex modules. Estimate lines removable.
C. Logic bugs/holes: auth/ownership, validation, races, error handling, data-loss, edge cases. Severity + suggested fix. Verify each by reading code carefully; mark confidence.
D. OCR pipeline inventory: the full flow (upload -> preprocessing -> prompt -> LLM call -> parsing -> heuristics -> validation -> candidates). List every rule-based heuristic (name matching, unit guessing, row repair, post-processing) and classify: (1) move into LLM prompt/schema, (2) keep as deterministic correctness validation, (3) delete. Quote the current prompt(s) and their location. List existing OCR fixtures/samples in tests/ and whether the configured LLM endpoint (config files, docs/runbooks/ocr.md, the NAS config is at /data/docker/data/longlivehealth/config.toml on host nas but do not read credentials) appears reachable from this host (you may curl a /v1/models or health endpoint without credentials).
E. Any DB schema change risks.
Be concrete. Baseline: backend tests pass with LONGLIVEHEALTH_LOINC_ARCHIVE=$HOME/dev/longlivehealth/dist/loinc/Loinc.zip cargo test --locked --release --all-targets (in src/backend_api).
