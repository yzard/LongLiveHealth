"""Opt-in real-model regression: row dates, unrelated dates and absent dates.

Run with Pillow installed and --data-dir API_CONFIG_DIRECTORY.
Only synthetic laboratory data is sent. The service credential stays in TOML.
"""

import argparse
import json
import subprocess
import tempfile
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--data-dir', type=Path, required=True)
    parser.add_argument('--binary', type=Path, default=Path(__file__).resolve().parents[2] / 'build/backend_api/target/release/longlivehealth')
    args = parser.parse_args()
    image = Image.new('RGB', (1400, 1000), 'white')
    draw = ImageDraw.Draw(image)
    font = ImageFont.load_default(size=30)
    for position, text in [
        ((50, 40), 'Example Laboratory'),
        ((50, 100), 'DOB: Apr 23, 1984'),
        ((50, 150), 'Report generated: Oct 30, 2026'),
        ((50, 300), 'Potassium'),
        ((50, 350), '4.5 mmol/L'),
        ((1050, 300), 'Jul 30, 2026'),
        ((50, 500), 'Sodium'),
        ((50, 550), '139 mmol/L'),
        ((1050, 500), 'Aug 15, 2026'),
        ((50, 700), 'Calcium'),
        ((50, 750), '9.5 mg/dL'),
    ]:
        draw.text(position, text, fill='black', font=font)
    for y in [420, 620, 820]:
        draw.line((50, y, 1350, y), fill='gray', width=2)
    with tempfile.TemporaryDirectory() as tmp:
        directory = Path(tmp).resolve()
        source = directory / 'synthetic.png'
        image.save(source)
        data = directory / 'data'
        data.mkdir(mode=0o700)
        output = directory / 'results'
        subprocess.run([
            args.binary, '--data-dir', data, 'ocr-extract', '--config', args.data_dir.resolve() / 'config.toml',
            '--input', source, '--output', output,
        ], check=True)
        page = json.loads((output / 'v23/synthetic/run-1/page-1.json').read_text())
    assert page['status_code'] == 200 and page['finish_reason'] == 'stop'
    actual = {item['raw_name']: item['sampled_at'] for item in page['candidates']}
    expected = {'Potassium': '2026-07-30', 'Sodium': '2026-08-15', 'Calcium': None}
    if actual != expected or len(page['candidates']) != len(expected):
        raise AssertionError(f'Incorrect row dates: {actual!r}')
    if not any(issue.get('item_name') == 'Calcium' and issue.get('field') == 'collection_date' for issue in page['diagnostics']):
        raise AssertionError('The genuinely undated row must produce a collection-date diagnostic')
    print('PASS shared model: separate row dates, DOB/report-date exclusion, missing-date diagnostic')


if __name__ == '__main__':
    main()
