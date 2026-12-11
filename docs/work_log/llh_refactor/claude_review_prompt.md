You are reviewing a refactor of Long Live Health in the current directory (~/dev/longlivehealth). Read AGENTS.md, docs/refactor_plan.md, /home/zyin/llh_refactor/IMPLEMENTATION_SUMMARY.md, then review the 25 commits 07ff4b7..ae76f3c (git log / git show / git diff 07ff4b7..ae76f3c -- src). The owner's coding skills are in ~/.claude/skills (general-coding, refactoring, naming-conventions, oop-code, project-structure, axum-server, sql-coding) — judge against them.

Be economical with tokens: do the review yourself, do not spawn more than 2 subagents, and focus on src/backend_api and src/frontend diffs.

Write the review ONLY to docs/refactor_review_claude.md (do not modify any other file). Contents, as a prioritized numbered list (P0/P1/P2), each item with file:line, the problem, and the concrete fix:
1. Logic bugs introduced or left by these commits.
2. Regression risks for mobile clients (iOS/Android): the mobile API and behavior must not change. Check the export v2 change, error shapes, status codes, field names, pagination, auth/rotation.
3. Over-engineering: code added in this refactor that is not worth its size (e.g. the offline OCR v23 prompt/schema/decoder/eval scaffolding that production does not use — production stays on OCR v22 and no live OCR comparison will be done; decide whether it should be deleted or reduced), excessive abstraction, unnecessary tests scaffolding.
4. Concrete code-size reductions: the backend grew +836 net lines vs 07ff4b7; the goal is net simpler than 07ff4b7. List specific deletions/merges with estimated lines saved.
5. The startup query `SELECT relative_path FROM raw_files UNION SELECT raw_path AS relative_path FROM health_originals UNION SELECT relative_path FROM cleanup_files` took 10.8s on production startup: find where it runs and suggest a cheap fix (index, avoid UNION dedupe, run in background, etc.).
End with an "Accepted implementation list" an implementing agent can execute directly, each item marked safe/needs-care. Print a short summary when done.
