Implement the brief at /home/zyin/llh_refactor/codex_conflict_brief.md in full (read it completely; it is the architect's authoritative spec). Base is ~/dev/longlivehealth HEAD 9ff1a77.
Follow ~/.codex/skills (general-coding, naming-conventions, code-formatting, add-modify-codebase, sql-coding).
Never copy private health values, IDs or names from ~/llh_refactor into the repo, tests or commits.
Gates in src/backend_api: cargo fmt --check; cargo clippy --locked --release --all-targets -- -D warnings; LONGLIVEHEALTH_LOINC_ARCHIVE=$HOME/dev/longlivehealth/dist/loinc/Loinc.zip cargo test --locked --release --all-targets. All must pass.
Commit on main with a clear message. Do not push. Do not build docker. Do not touch the NAS.
Print a short summary: files changed, tests added, gate results, commit hash.
