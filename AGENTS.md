# Blood test domain

Read [the domain contract](docs/blood-test-items.md) before changing laboratory imports, review, linking, Browse, or reference ranges.

- An LLH blood test item is the account's durable Browse identity. It has zero or more LOINC codes and entries from multiple sources.
- An imported blood test item preserves the source name, value, unit, reference interval, collection date, codes and original evidence. OCR, PDF, images and Apple Health clinical records follow this model.
- Linking assigns an existing LLH item ID. New → Submit creates the same kind of LLH identity. Drafts and OCR candidates do not create Browse identities.
- Validate analyte identity using names, approved aliases and compatible LOINC information. Similar names require review. Units alone never establish identity.
- Accept a convertible source unit. A target with no specified unit permits association, while retaining the source unit. Dimensionless `1` is an explicit unit and must not be treated as unspecified.
- Preserve original source fields. Converted values are derived values.
- Keep each source's reference intervals attributable. Group equal bounds with the same unit and inclusivity. List all contributing sources, mark general guidance, and count each measured day once per interval.
- Use ImportedBloodTestItem for extracted result payloads and LlhBloodTestItem for owned item definitions. Existing metric_id wire fields identify an LLH item. Do not use a report title as a substitute for its approved item ID.
- Update producers, consumers and behavioral tests together. Apply the same contract to iOS, Android and API callers.

For prompt changes, replay the same synthetic page and catalog with fixed inference settings. Compare the raw fields, proposed links, interval provenance and measured-day counts. Include an ambiguous match. Report parser checks separately from actual model output.

## Verification across clients

Trace imports through the page prompt, parser, draft and review UI. Check [the API contract](docs/api.md) and `tests/backend_api/` against the affected clients. For analysis or coaching, verify evidence IDs and the response schema with both sufficient and insufficient evidence. Keep personal records out of reports. Distinguish simulated responses from live inference and identify any untested platforms.
