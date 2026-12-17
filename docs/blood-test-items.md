# Blood test items

## LLH blood test item

An **LLH blood test item** is the stable item browsed under Blood Work. It is the concept previously called a database metric. Its ID identifies the item across reports, sources, aliases and display-name changes. It can have zero or multiple LOINC numbers. An imported observation belongs to at most one LLH blood test item at a time.

`LlhBloodTestItem` represents an owned definition. The existing `metric_id` API field and database key carry its identity. Built-in definitions and account-owned definitions participate in the same item lookup. LOINC associations are stored separately in `lab_metric_loinc_links` and enriched from the packaged official LOINC release.

## Imported blood test item

An **imported blood test item** is one extracted source result, represented by `ImportedBloodTestItem`. It retains its printed name, raw value, unit, reference interval, collection date, source codes and evidence. PDF OCR, photographs and Apple Health clinical laboratory imports all supply source results. The original archive is retained alongside structured query data.

An imported name can differ from the current LLH item name. Review displays the selected item's current name alongside the original extraction. Saving changes updates the same draft. Submitting assigns a formal item ID and publishes the result. Rescan extracts new draft results through the current catalogue and prompt.

## Association

Check whether names, established aliases and available LOINC evidence identify the same analyte. Automatic suggestions require positive name evidence. A reviewer can select an item for an unfamiliar printed name. A name that identifies a different known analyte blocks the selection. Incompatible analytes, specimens or result types require distinct items. Method differences follow the documented LOINC compatibility policy.

Compare units after establishing identity. Equivalent and convertible units permit association. An LLH item without a specified unit also permits association, retaining the imported unit. The explicit dimensionless unit `1` is distinct from a missing unit. An unknown conversion must be reported with both source and destination units. An association does not establish a conversion factor.

Normalization produces derived values and intervals. Original values and units remain attributable to the imported item. Plot only compatible derived values together. Retain all source results in historical values, including results that cannot be plotted.

## Reference intervals

A source interval belongs to the imported result and its source. Group equal bounds with the same unit and inclusivity. List all contributing sources, mark general guidance, and count each measured day once per interval. Multiple source intervals may coexist under one LLH item. Published medical guidance has its own provenance and applicability conditions.

## Verification example

Use two synthetic reports for the same item on the same day. Give them identical bounds, units and inclusivity. Expect one measured day and both sources in the interval group. Change one endpoint from inclusive to exclusive and verify that the groups split while the original values remain unchanged.

## Storage boundary

`observations` stores submitted report results and their LLH item IDs. `draft.observations` stores pending report results. `health_records` preserves platform clinical imports. These transport-specific stores must resolve to the same LLH item contract for Browse. The current schema in `src/backend_api/database/schema.sql` is authoritative.

A blank standard unit preserves the printed quantity on its own scale. A numeric result with no printed unit uses the “Not reported” chart series. An item with unit `1` accepts a recognized qualitative result such as “Negative” even when the source prints a physical unit. Numeric results still require compatible units. The service keeps older approved entries and their original units.

An Apple clinical title that identifies a different known item leaves the coded result pending and preserves its FHIR evidence. An unfamiliar title or a printed physical unit alone does not mark a coded result pending. Each observation contributes its own interval to `chart_ranges.reference_days`, including repeated values at the same time.
