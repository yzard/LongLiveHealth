"""Score private ocr-extract artifacts. Rates use only the pages present in each run."""

import argparse
import json
import math
import re
import statistics
import tempfile
import unicodedata
from collections import Counter, defaultdict, deque
from dataclasses import dataclass, field
from pathlib import Path

Row = dict
CODE = r'[0-9]{1,7}-[0-9]'
PAGE_FILE = re.compile(r'page-([1-9][0-9]*)\.json')
FIELDS = ('value', 'unit', 'unit_lenient', 'reference_range', 'flag', 'collection_date')


def collapse(value: str | None) -> str | None:
    return None if value is None else ' '.join(value.split())


def result(value: str | None) -> str | None:
    return None if value is None else collapse(unicodedata.normalize('NFKC', value))


def identity(row: Row) -> tuple[str, str | None]:
    name = unicodedata.normalize('NFKC', row['raw_name']).strip().lower()
    suffix = re.search(r'\(\s*(' + CODE + r')\s*\)$', name)
    if suffix:
        code = suffix[1]
        name = name[: suffix.start()]
    else:
        local = (row.get('raw_lab_code') or '').strip()
        code = local if re.fullmatch(CODE, local) else None
    return ''.join(char for char in name if char.isalnum()), code


def builtin(metric_id: str | None) -> bool:
    return bool(metric_id) and ':' not in metric_id


def match_page(truth: list[Row], candidates: list[Row]) -> tuple[list[tuple[int, int, int]], list[int]]:
    gt_keys = [identity(row) for row in truth]
    keys = [identity(row) for row in candidates]
    pairs = []
    matched = set()
    remaining = dict.fromkeys(range(len(candidates)))
    for tier in range(1, 5):
        for i, (name, code) in enumerate(gt_keys):
            if i in matched:
                continue
            choices = []
            for j in remaining:
                other_name, other_code = keys[j]
                if tier == 1:
                    agrees = bool(name and code) and (name, code) == (other_name, other_code)
                elif tier == 2:
                    agrees = bool(name) and name == other_name
                elif tier == 3:
                    agrees = code is not None and code == other_code
                else:
                    metric = truth[i].get('metric_id')
                    agrees = builtin(metric) and metric in (
                        candidates[j].get('ocr_metric_candidate'),
                        candidates[j].get('resolved_metric_id'),
                    )
                if agrees:
                    choices.append(j)
            if choices:
                best = next(
                    (j for j in choices if result(truth[i]['raw_result']) == result(candidates[j]['raw_result'])),
                    choices[0],
                )
                pairs.append((i, best, tier))
                matched.add(i)
                del remaining[best]
    return pairs, list(remaining)


def fields(row: Row) -> tuple:
    unit = collapse(row.get('raw_unit'))
    interval = collapse(row.get('reference_range'))
    return (
        result(row['raw_result']),
        unit,
        None if unit is None else unit.casefold().replace('μ', 'u'),
        None if interval is None else interval.translate(str.maketrans('–—~', '---')),
        row.get('report_flag'),
        row.get('sampled_at'),
    )


def rate(numerator: int, denominator: int) -> float | None:
    return numerator / denominator if denominator else None


def model_proposals(content: str | None) -> dict:
    proposals = defaultdict(deque)
    if not content:
        return proposals
    text = content.strip()
    if text.startswith('```') and text.endswith('```'):
        text = text.removeprefix('```json').removeprefix('```').removesuffix('```').strip()
    try:
        data = json.loads(text)
    except ValueError:
        return proposals
    rows = data.get('observations') if isinstance(data, dict) else data
    for row in rows if isinstance(rows, list) else ():
        if not isinstance(row, dict):
            continue
        if 'quote' in row:
            quote = row['quote']
            metric = row.get('metric_id')
        elif isinstance(row.get('source'), dict):
            quote = row['source'].get('quote')
            proposal = row.get('proposal')
            metric = proposal.get('metric_id') if isinstance(proposal, dict) else row.get('ocr_metric_candidate')
        else:
            continue
        key = (row.get('raw_name'), row.get('raw_result'), quote)
        if all(isinstance(value, str) for value in key):
            proposals[key].append(metric)
    return proposals


@dataclass
class Counts:
    totals: Counter = field(default_factory=Counter)
    latencies: list[int] = field(default_factory=list)

    def add_page(self, record: dict, truth: list[Row], precision: bool) -> list[Row]:
        rows = record['candidates']
        pairs, extras = match_page(truth, rows)
        n = self.totals
        n.update(pages=1, gt=len(truth), predicted=len(rows), matched=len(pairs), extras=len(extras))
        if precision:
            n.update(precision_matched=len(pairs), precision_predicted=len(rows))
        for i, j, tier in pairs:
            n[f'tier_{tier}'] += 1
            gt, predicted = truth[i], rows[j]
            for name, a, b in zip(FIELDS, fields(gt), fields(predicted), strict=True):
                n[name] += a == b
            metric = gt.get('metric_id')
            if builtin(metric):
                candidate, resolved = predicted.get('ocr_metric_candidate'), predicted.get('resolved_metric_id')
                n['builtin_matched'] += 1
                n['correct_candidate'] += metric in (candidate, resolved)
                suggestion = candidate or resolved
                n['wrong_candidate'] += suggestion is not None and suggestion != metric
        n['new_metric'] += sum(r.get('ocr_new_metric') is not None for r in rows)
        proposals = model_proposals(record['content'])
        for r in rows:
            original = proposals[(r['raw_name'], r['raw_result'], r['source']['quote'])]
            if original:
                proposed = original.popleft()
                n['proposal_overrides'] += bool(
                    proposed and r.get('ocr_metric_candidate') and proposed != r['ocr_metric_candidate']
                )
        n['invalid_pages'] += record['status_code'] == 422 or record.get('error') == 'invalid_structured_output'
        n['failed_pages'] += record['status'] == 'failed'
        n['needs_review_pages'] += record['status'] == 'needs_review'
        n['length_pages'] += record['finish_reason'] == 'length'
        n['warnings'] += len(record['warnings'])
        n['row_diagnostics'] += len(record['diagnostics']) + sum(
            bool(re.match(r'Row [0-9]+ could not be read:', w)) for w in record['warnings']
        )
        self.latencies.append(record['elapsed_ms'])
        tokens = (record['usage'] or {}).get('completion_tokens')
        if tokens is not None:
            n.update(completion_tokens=tokens, usage_pages=1)
        return [rows[j] for j in extras]

    def merge(self, other: 'Counts') -> None:
        self.totals.update(other.totals)
        self.latencies.extend(other.latencies)

    def metrics(self) -> dict:
        n = self.totals
        counts = (
            'pages',
            'gt',
            'predicted',
            'matched',
            'extras',
            'precision_matched',
            'precision_predicted',
            'builtin_matched',
            'tier_1',
            'tier_2',
            'tier_3',
            'tier_4',
            'invalid_pages',
            'failed_pages',
            'length_pages',
            'needs_review_pages',
            'row_diagnostics',
            'warnings',
            'usage_pages',
            'proposal_overrides',
        )
        metrics = {key: n[key] for key in counts}
        metrics.update({name: rate(n[name], n['matched']) for name in FIELDS})
        metrics.update(
            recall=rate(n['matched'], n['gt']),
            precision_approx=rate(n['precision_matched'], n['precision_predicted']),
            candidate_accuracy=rate(n['correct_candidate'], n['builtin_matched']),
            wrong_candidate_rate=rate(n['wrong_candidate'], n['builtin_matched']),
            new_metric_rate=rate(n['new_metric'], n['predicted']),
            needs_review_rate=rate(n['needs_review_pages'], n['pages']),
            warnings_per_page=rate(n['warnings'], n['pages']),
            median_elapsed_ms=statistics.median(self.latencies),
            p95_elapsed_ms=sorted(self.latencies)[math.ceil(0.95 * len(self.latencies)) - 1],
            completion_tokens=n['completion_tokens'] if n['usage_pages'] else None,
        )
        return metrics


def summarize(runs: list[dict]) -> dict:
    summary = {}
    for key in runs[0]:
        values = [run[key] for run in runs if run[key] is not None]
        summary[key] = (
            dict(mean=statistics.mean(values), min=min(values), max=max(values), span=max(values) - min(values))
            if values
            else None
        )
    return summary


def read_json(path: Path) -> object:
    return json.loads(path.read_text(encoding='utf-8'))


def load_corrections(path: Path | None) -> dict[str, dict]:
    corrections = {}
    if path is None:
        return corrections
    entries = read_json(path)
    if not isinstance(entries, list):
        raise ValueError('Expected a list of ground-truth corrections')
    for entry in entries:
        observation = entry['observation_id']
        field = entry['field']
        value = entry['value']
        if not isinstance(observation, str) or not observation.strip():
            raise ValueError('Correction requires an observation ID')
        if field not in (
            'raw_name',
            'raw_lab_code',
            'raw_result',
            'raw_unit',
            'reference_range',
            'report_flag',
            'sampled_at',
            'metric_id',
        ):
            raise ValueError(f'Unknown correction field: {field}')
        if not isinstance(entry['evidence'], str) or not entry['evidence'].strip():
            raise ValueError('Correction requires printed evidence')
        if value is not None and not isinstance(value, str):
            raise ValueError('Correction value must be text or null')
        if field in ('raw_name', 'raw_result') and not value:
            raise ValueError(f'{field} requires a value')
        fields = corrections.setdefault(observation, {})
        if field in fields:
            raise ValueError(f'Duplicate correction for {observation}, {field}')
        fields[field] = value
    return corrections


def run_pages(path: Path):
    if path.is_dir():
        for page_file in sorted(path.glob('page-*.json')):
            if match := PAGE_FILE.fullmatch(page_file.name):
                yield int(match[1]), read_json(page_file)
        return
    with path.open(encoding='utf-8') as lines:
        for line in lines:
            data = json.loads(line)
            response = data['response']
            if response is None:
                if data['status'] != 'failed' or not data.get('error'):
                    raise ValueError(f'Missing response for page {data["page"]}')
                response = {}
            try:
                raw = json.loads(response.get('raw_response_body', ''))
            except ValueError:
                raw = {}
            if not isinstance(raw, dict):
                raw = {}
            choices = raw.get('choices')
            first = choices[0] if isinstance(choices, list) and choices else None
            data.update(
                model=raw.get('model') or response.get('model'),
                prompt_version=response.get('prompt_version', 'laboratory-page-v23'),
                content=response.get('content'),
                error=(response.get('error') or {}).get('code', data.get('error')),
                status_code=None,
                usage=raw.get('usage'),
                finish_reason=first.get('finish_reason') if isinstance(first, dict) else None,
            )
            yield data['page'], data


def evaluate(observations: Path, reports: Path, runs: Path, excluded: set[str], corrections: Path | None) -> dict:
    pending = load_corrections(corrections)
    corrections_applied = 0
    manifest = {r['report_id']: r['page_count'] for r in read_json(reports)}
    if unknown := excluded - manifest.keys():
        raise ValueError(f'Unknown precision exclusions: {sorted(unknown)}')
    by_page = defaultdict(list)
    for item in read_json(observations):
        if item.get('status') != 'submitted':
            continue
        row = json.loads(item['payload_json'])
        changes = pending.pop(item.get('observation_id'), {})
        row.update(changes)
        corrections_applied += len(changes)
        report = item['report_id']
        page = row['source']['page']
        if not 1 <= page <= manifest[report]:
            raise ValueError('Ground truth page outside report')
        by_page[report, page].append(row)

    if pending:
        raise ValueError(f'No submitted observation for correction: {sorted(pending)}')
    versions, extras, scopes = {}, {}, {}
    for version in ('v22', 'v23'):
        report_scores, overall = {}, defaultdict(Counts)
        for directory in sorted((runs / version).glob('*/run-*')):
            report = directory.parent.name
            run = directory.stem if directory.suffix == '.jsonl' else directory.name
            if report not in manifest or not re.fullmatch(r'run-[1-9][0-9]*', run) or (version == 'v22' and not directory.is_dir()):
                raise ValueError(f'Unknown report or run: {directory}')
            counts = Counts()
            timings, models, unmatched = [], set(), []
            if (version, report, run) in scopes:
                raise ValueError(f'Duplicate run: {directory}')
            seen = set()
            for page, data in run_pages(directory):
                if (
                    type(page) is not int
                    or page in seen
                    or data['page'] != page
                    or not 1 <= page <= manifest[report]
                    or data['prompt_version'] != f'laboratory-page-{version}'
                ):
                    raise ValueError(f'Page metadata differs from its run: {directory}')
                seen.add(page)
                if any(row['source']['page'] != page for row in data['candidates']):
                    raise ValueError(f'Candidate on wrong page: {directory}')
                timings.append(
                    dict(
                        page=page,
                        elapsed_ms=data['elapsed_ms'],
                        completion_tokens=(data['usage'] or {}).get('completion_tokens'),
                    )
                )
                if data['model'] is not None:
                    models.add(data['model'])
                for row in counts.add_page(data, by_page[report, page], report not in excluded):
                    unmatched.append(
                        dict(
                            page=page,
                            raw_name=row['raw_name'],
                            raw_result=row['raw_result'],
                            raw_unit=row.get('raw_unit'),
                        )
                    )
            if not timings:
                raise ValueError(f'Run has no page records: {directory}')
            timings.sort(key=lambda entry: entry['page'])
            pages = [entry['page'] for entry in timings]
            extras[version, report, run] = unmatched
            scopes[version, report, run] = pages
            entry = report_scores.setdefault(report, dict(runs={}, expected_pages=manifest[report]))
            entry['runs'][run] = dict(
                metrics=counts.metrics(), pages=pages, page_timings=timings, models=sorted(models)
            )
            overall[run].merge(counts)
        if overall:
            for entry in report_scores.values():
                entry['summary'] = summarize([r['metrics'] for r in entry['runs'].values()])
            total_runs = {run: counts.metrics() for run, counts in overall.items()}
            coverage = {}
            for run in overall:
                missing = {}
                models = set()
                for report, count in manifest.items():
                    record = report_scores.get(report, {}).get('runs', {}).get(run, {})
                    absent = sorted(set(range(1, count + 1)) - set(record.get('pages', [])))
                    if absent:
                        missing[report] = absent
                    models.update(record.get('models', []))
                coverage[run] = dict(complete=not missing, missing_pages=missing, models=sorted(models))
            versions[version] = dict(
                reports=report_scores,
                runs=total_runs,
                coverage=coverage,
                summary=summarize(list(total_runs.values())),
                missing_reports=sorted(manifest.keys() - report_scores.keys()),
            )
    if not versions:
        raise ValueError('No OCR run directories found')
    comparisons = []
    for (version, report, run), rows in extras.items():
        baseline = ('v22', report, run)
        if version != 'v23' or baseline not in extras or scopes[baseline] != scopes[version, report, run]:
            continue

        def signature(row: dict) -> tuple:
            return row['page'], identity(row), result(row['raw_result']), collapse(row['raw_unit'])

        remaining = Counter(map(signature, extras[baseline]))
        new = []
        for row in rows:
            key = signature(row)
            if remaining[key]:
                remaining[key] -= 1
            else:
                new.append(row)
        comparisons.append(
            dict(
                report=report,
                run=run,
                extras_delta=len(rows) - len(extras[baseline]),
                new_extras=len(new),
                audit=new[:20],
            )
        )
    return dict(
        versions=versions,
        corrections_applied=corrections_applied,
        extras_comparison=comparisons,
        excluded_precision=sorted(excluded),
        coverage='Scores use recorded pages. Failed pages contribute zero candidates. Compare runs with identical coverage and model.',
        denominator='Field and candidate rates use matched rows. Candidate rates require a built-in ground truth ID. New metric rate uses all predictions.',
    )


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('observations', 'reports', 'runs', 'out'):
        parser.add_argument('--' + name, type=Path, required=True)
    parser.add_argument('--corrections', type=Path, help='Private JSON file of ground-truth corrections')
    parser.add_argument('--exclude-precision', action='append', default=[])
    args = parser.parse_args()
    destination = args.out.resolve()
    if destination.is_relative_to(Path(__file__).resolve().parents[2]):
        parser.error('Write private scores outside the repository')
    try:
        scores = evaluate(args.observations, args.reports, args.runs, set(args.exclude_precision), args.corrections)
        destination.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
        # Keep an interrupted write from replacing a complete private score.
        with tempfile.TemporaryDirectory(dir=destination.parent) as temp:
            temporary = Path(temp) / 'score.json'
            temporary.touch(mode=0o600)
            with temporary.open('w', encoding='utf-8') as handle:
                json.dump(scores, handle, ensure_ascii=False, indent=2, allow_nan=False)
                handle.write('\n')
            temporary.replace(destination)
    except (ValueError, KeyError, TypeError, OSError) as error:
        parser.exit(1, f'Scoring failed: {error}\n')


if __name__ == '__main__':
    main()
