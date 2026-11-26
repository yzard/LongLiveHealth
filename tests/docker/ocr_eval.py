"""Score two offline OCR projections against labels in visual order."""

import argparse
import json
import os
import subprocess
import tempfile
from collections import Counter, defaultdict, deque
from pathlib import Path


def occurrence(row):
    source = row.get('source') or {}
    return source.get('page', 1), row['raw_name'], tuple(source.get('bounding_box') or ())


def score(labels, response):
    expected = defaultdict(deque)
    fields = Counter()
    correct = Counter()
    for label in labels:
        expected[occurrence(label)].append(label)
        fields.update(key for key in label if key != 'source')
    rows = response.get('observations') or []
    matches = 0
    fabricated = Counter()
    assignments = 0
    for row in rows:
        assignments += int(row.get('metric_id') is not None)
        group = expected.get(occurrence(row))
        if not group:
            continue
        matches += 1
        label = group.popleft()
        for key, value in label.items():
            if key == 'source':
                continue
            if key in row and value == row[key]:
                correct[key] += 1
            if value is None and row.get(key) is not None:
                fabricated[key] += 1
    return {
        'matched': matches,
        'expected': len(labels),
        'returned': len(rows),
        'missing': len(labels) - matches,
        'extra': len(rows) - matches,
        'fields': {key: {'correct': correct[key], 'total': total} for key, total in fields.items()},
        'fabricated_fields': dict(fabricated),
        'assigned_ids': assignments,
        'diagnostics': response.get('diagnostics', []),
    }


def replay(output):
    root = Path(__file__).resolve().parents[2]
    fixtures = root / 'tests/backend_api/fixtures/ocr-eval'
    output = output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ, LLH_REPLAY_OUTPUT=str(output), CARGO_TARGET_DIR=str(root / 'build/backend_api/target'))
    env.setdefault('LONGLIVEHEALTH_LOINC_ARCHIVE', str(root / 'dist/loinc/Loinc.zip'))
    cargo = ['cargo', 'test', '--locked', '--release']
    with tempfile.TemporaryDirectory() as temporary:
        checkout = Path(temporary) / 'baseline'
        subprocess.run(['git', 'worktree', 'add', '--detach', checkout, '07ff4b7'], cwd=root, check=True)
        try:
            tests = checkout / 'tests/backend_api'
            (tests / 'baseline_replay.rs').write_bytes(Path(__file__).with_name('ocr_baseline_replay.rs').read_bytes())
            (tests / 'fixtures/dates-v22.json').write_bytes((fixtures / 'dates-v22.json').read_bytes())
            with (tests / 'lib.rs').open('a') as stream:
                stream.write('\nmod baseline_replay;\n')
            subprocess.run(
                [*cargo, '--test', 'backend_api', 'frozen_adapter_replay'],
                cwd=checkout / 'src/backend_api',
                env=env,
                check=True,
            )
        finally:
            subprocess.run(['git', 'worktree', 'remove', '--force', checkout], cwd=root, check=True)
    subprocess.run(
        [*cargo, '--lib', 'replay_dates_and_isolate_a_malformed_sibling'],
        cwd=root / 'src/backend_api',
        env=env,
        check=True,
    )
    labels = json.loads((fixtures / 'dates-labels.json').read_text())
    for case in ['', '-invalid']:
        scores = {
            version: score(labels, json.loads((output / f'{version}{case}.json').read_text()))
            for version in ['baseline', 'candidate']
        }
        (output / f'scores{case}.json').write_text(json.dumps(scores, indent=2) + '\n')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--replay', action='store_true', help='Replay both Rust decoders in synthetic fixtures')
    parser.add_argument('--labels', type=Path)
    parser.add_argument('--baseline', type=Path)
    parser.add_argument('--candidate', type=Path)
    parser.add_argument('--output', required=True, type=Path)
    args = parser.parse_args()
    if args.replay:
        replay(args.output)
        return
    if not all([args.labels, args.baseline, args.candidate]):
        parser.error('Supply two projection files and labels, or use --replay')
    labels = json.loads(args.labels.read_text())
    scores = {
        name: score(labels, json.loads(path.read_text()))
        for name, path in [('baseline', args.baseline), ('candidate', args.candidate)]
    }
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(scores, indent=2) + '\n')
    print(json.dumps(scores, sort_keys=True))


if __name__ == '__main__':
    main()
