# OCR evaluation, November 26, 2026

The production worker keeps laboratory-page-v22. The offline v23 decoder preserves two readable rows when a sibling has an invalid result type. This run cannot measure model accuracy or support a production cutover.

## Inputs and comparison

The three labels come from the synthetic page in `tests/docker/collection_dates.py`. Potassium and sodium have different collection dates. Calcium has no collection date. The two replies are scripted transcriptions in the v22 and v23 formats. No provider produced these replies. The fault case changes the sodium result from a string to a Boolean in both inputs.

The baseline replays the provider wrapper from commit `07ff4b7` in a separate checkout. The candidate uses the closed v23 schema and the Rust projection. The scorer matches each occurrence once by page, name, box and occurrence order. Missing rows count against every labeled field.

| Input and decoder | Rows recovered | Name | Result | Unit | Date |
| --- | ---: | ---: | ---: | ---: | ---: |
| Complete reply, v22 | 3/3 | 3/3 | 3/3 | 3/3 | 3/3 |
| Complete reply, v23 | 3/3 | 3/3 | 3/3 | 3/3 | 3/3 |
| Invalid sibling, v22 | 0/3 | 0/3 | 0/3 | 0/3 | 0/3 |
| Invalid sibling, v23 | 2/3 | 2/3 | 2/3 | 2/3 | 2/3 |

Both decoders returned zero extra rows and assigned zero metric IDs. The candidate identified row 2 on page 1 and kept calcium undated. The baseline recorded an invalid structured response. Separate scorer tests cover deletions, swapped dates, incorrect units and duplicates.

## Candidate and release decision

The v23 prompt asks for each printed occurrence, its evidence, applicable date and unit, and one mapping proposal. The schema distinguishes a local code from a printed LOINC. The decoder rejects extra row fields and protects valid siblings. It keeps threshold claims in the source evidence. The current worker still computes unit conversions and checks white cell counts.

The fixture run measures the decoders after transcription. Held-out image layouts, evidence localization, reviewer corrections, provider schema support, latency and token use remain unmeasured. No recorded v23 vision responses were available. A paired run through two workers with an authorized model and a labeled corpus remains open. The live inference path, its prompt and its heuristics stay at v22.

## Reproduce offline

From the repository root, run the commands below with the official LOINC ZIP in `dist/loinc/Loinc.zip`. The replay writes the decoded responses, indexed diagnostics and scores under the output directory. It creates and removes a disposable baseline checkout. It uses no operator configuration.

```sh
python3 -B tests/docker/ocr_eval.py --replay --output build/ocr-eval
python3 -B tests/docker/test_ocr_eval.py
```
