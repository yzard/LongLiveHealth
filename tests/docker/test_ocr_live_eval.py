import json
import tempfile
import unittest
from pathlib import Path

from ocr_live_eval import Counts, evaluate, identity, load_corrections, match_page


def row(name: str, value: str, metric: str | None = None) -> dict:
    return dict(raw_name=name, raw_result=value, metric_id=metric, source=dict(page=1, quote=name + ' ' + value))


def record(page: int, rows: list[dict], version: str) -> dict:
    return dict(
        page=page,
        candidates=rows,
        prompt_version='laboratory-page-' + version,
        model='fixture',
        status='extracted',
        status_code=200,
        finish_reason='stop',
        usage={'completion_tokens': 4},
        elapsed_ms=100,
        warnings=[],
        diagnostics=[],
        content=None,
    )


class ScoringTests(unittest.TestCase):
    def test_tiers_and_repeated_names_prefer_the_matching_value(self) -> None:
        gt = [
            row('ａ（１２３４－５）', '1'),
            row('A (1234-5)', '2'),
            row('B', '<3'),
            row('C (123-4)', '4'),
            row('Another label', '5', 'existing'),
            row('Unmatched', '0', 'custom:untrusted'),
        ]
        rows = [
            gt[1].copy(),
            gt[0].copy(),
            row('B (555-5)', '<3'),
            dict(row('C revised', '4'), raw_lab_code='123-4'),
            dict(row('Alias', '5'), resolved_metric_id='existing'),
            dict(row('Other', '0'), ocr_metric_candidate='custom:untrusted'),
            row('A (1234-5)', '3'),
        ]
        self.assertEqual(([(0, 1, 1), (1, 0, 1), (2, 2, 2), (3, 3, 3), (4, 4, 4)], [5, 6]), match_page(gt, rows))
        self.assertEqual(('白细胞', '123-4'), identity(row('白细胞（１２３－４）', '3')))

    def test_fields_nulls_wrong_candidate_and_precision_denominators(self) -> None:
        truth = [row('A', '＜ １', 'first'), dict(row('B', '2', 'second'), raw_unit='µg/L', reference_range='1–3')]
        rows = [
            dict(row('A', '< 1'), ocr_metric_candidate='wrong', resolved_metric_id='first'),
            dict(row('B', '2'), raw_unit='ug/l', reference_range='1-3', ocr_new_metric={}),
        ]
        counts = Counts()
        counts.add_page(record(1, rows, 'v22'), truth, False)
        metrics = counts.metrics()
        for key in ('value', 'unit_lenient', 'reference_range', 'flag', 'collection_date', 'recall'):
            self.assertEqual(metrics[key], 1, key)
        for key in ('unit', 'candidate_accuracy', 'wrong_candidate_rate', 'new_metric_rate'):
            self.assertEqual(metrics[key], 0.5, key)
        self.assertIsNone(metrics['precision_approx'])

    def test_artifact_layout_page_scope_failures_and_paired_extras(self) -> None:
        with tempfile.TemporaryDirectory() as root:
            path = Path(root)
            obs = path / 'observations.json'
            reports = path / 'reports.json'
            reports.write_text(
                json.dumps([dict(report_id='fixture', page_count=3), dict(report_id='partial', page_count=1)])
            )
            second = dict(row('B', '4'), source={'page': 2, 'quote': 'B 4'})
            obs.write_text(
                json.dumps(
                    [
                        dict(
                            report_id='fixture',
                            observation_id=item['raw_name'],
                            status='submitted',
                            payload_json=json.dumps(item),
                        )
                        for item in [row('A', '2'), second]
                    ]
                )
            )
            for version in ('v22', 'v23'):
                for run in (1, 2):
                    directory = path / version / 'fixture' / f'run-{run}'
                    rows = [dict(row('New', '2'), source=dict(page=3, quote='New 2'))] if version == 'v23' else []
                    pages = [record(1, [row('A', '2')], version), record(3, rows, version)]
                    if run == 2:
                        pages.append(dict(
                            record(2, [], version), status='failed', status_code=422, finish_reason='length',
                            diagnostics=[{}], warnings=['Row 3 could not be read: invalid structure'],
                            usage=None, elapsed_ms=150,
                        ))
                    if version == 'v22':
                        directory.mkdir(parents=True)
                        for data in pages:
                            (directory / f"page-{data['page']}.json").write_text(json.dumps(data))
                        (directory / 'page-1.raw.json').write_text('{}')
                    else:
                        directory.parent.mkdir(parents=True, exist_ok=True)
                        with directory.with_suffix('.jsonl').open('w') as stream:
                            for data in pages:
                                response = {key: data.pop(key) for key in ('model', 'content', 'prompt_version')}
                                response['raw_response_body'] = json.dumps(dict(
                                    choices=[dict(finish_reason=data.pop('finish_reason'))], usage=data.pop('usage'),
                                ))
                                if data.pop('status_code') == 422:
                                    response['error'] = dict(code='invalid_structured_output')
                                print(json.dumps(dict(data, response=response)), file=stream)
            scores = evaluate(obs, reports, path, {'partial'}, None)
            self.assertEqual(scores['corrections_applied'], 0)
            corrections = path / 'adjudications.json'
            change = dict(
                observation_id='A', field='reference_range', value='Negative', evidence='Printed range on page 1'
            )
            corrections.write_text(json.dumps([change]))
            corrected = evaluate(obs, reports, path, {'partial'}, corrections)
            self.assertEqual(corrected['corrections_applied'], 1)
            self.assertEqual(corrected['versions']['v23']['runs']['run-1']['reference_range'], 0)
            self.assertEqual(scores['versions']['v23']['runs']['run-1']['reference_range'], 1)
            self.assertNotIn('reference_range', json.loads(json.loads(obs.read_text())[0]['payload_json']))
            corrections.write_text(json.dumps([change, change]))
            with self.assertRaisesRegex(ValueError, 'Duplicate correction'):
                load_corrections(corrections)
            corrections.write_text(json.dumps([dict(change, observation_id='missing')]))
            with self.assertRaisesRegex(ValueError, 'No submitted observation'):
                evaluate(obs, reports, path, set(), corrections)
            stats = scores['versions']['v23']
            self.assertEqual(stats['runs']['run-1']['precision_approx'], 0.5)
            self.assertEqual(stats['runs']['run-2']['recall'], 0.5)
            self.assertEqual(stats['summary']['recall'], dict(mean=0.75, min=0.5, max=1, span=0.5))
            self.assertEqual(stats['runs']['run-2']['row_diagnostics'], 2)
            self.assertEqual(stats['runs']['run-2']['invalid_pages'], 1)
            self.assertEqual(stats['runs']['run-2']['length_pages'], 1)
            self.assertEqual(stats['runs']['run-2']['p95_elapsed_ms'], 150)
            timings = stats['reports']['fixture']['runs']['run-2']['page_timings']
            self.assertEqual(timings[0], dict(page=1, elapsed_ms=100, completion_tokens=4))
            self.assertEqual(timings[1], dict(page=2, elapsed_ms=150, completion_tokens=None))
            self.assertEqual(stats['coverage']['run-1']['missing_pages'], dict(fixture=[2], partial=[1]))
            self.assertEqual([d['extras_delta'] for d in scores['extras_comparison']], [1, 1])


if __name__ == '__main__':
    unittest.main()
