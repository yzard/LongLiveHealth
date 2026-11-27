"""Run the synthetic Chinese page through ocr-extract with a private configuration."""

import argparse
import json
import subprocess
import tempfile
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

ROWS = (
    ('白细胞', '6.5', '×10^9/L', '4.0–6.0', '↑'),
    ('中性粒细胞绝对值', '1.2', '×10^9/L', '1.8–6.3', '↓'),
    ('尿蛋白', '阴性', 'mg/dL', '阴性', ''),
    ('总胆红素', '未检测', '', '', ''),
)
DATE = '2024-05-06'
BINARY = Path(__file__).resolve().parents[2] / 'build/backend_api/target/release/longlivehealth'


def render(path: Path, font_path: Path) -> None:
    image = Image.new('RGB', (1590, 810), 'white')
    draw = ImageDraw.Draw(image)
    normal = ImageFont.truetype(str(font_path), 34)
    title = ImageFont.truetype(str(font_path), 48)
    draw.text((45, 35), '合成检验报告', font=title, fill='black')
    for i, line in enumerate(('采样时间 2024年05月06日', '报告时间 2024年05月07日', '出生日期 1980年01月12日')):
        draw.text((45, 118 + i * 49), line, font=normal, fill='black')
    columns = (45, 510, 765, 1075, 1405)
    for i, row in enumerate((('检验项目', '结果', '单位', '参考范围', '提示'), *ROWS)):
        y = 312 + i * 74
        draw.line((35, y - 8, 1555, y - 8), fill='gray', width=2)
        for x, label in zip(columns, row, strict=True):
            draw.text((x, y), label, font=normal, fill='black')
    draw.text((45, 715), '尿蛋白：阴性表示 <0.1 mg/dL。', font=normal, fill='black')
    image.save(path)


def validate(page: dict) -> None:
    text = page['content'].strip()
    if text.startswith('```') and text.endswith('```'):
        text = text.removeprefix('```json').removeprefix('```').removesuffix('```').strip()
    raw = json.loads(text)
    candidates = page['candidates']
    printed = raw['observations']
    if page['status_code'] != 200 or len(printed) != len(ROWS) or len(candidates) != len(ROWS):
        raise ValueError('Expected four decoded Chinese result rows')
    if {entry['date'] for entry in raw['collection_dates']} != {DATE} or page['report_collection_date']['date'] != DATE:
        raise ValueError('Expected the specimen collection date from the printed header')
    for row in ROWS:
        name, result, _, _, flag = row
        candidate = next((c for c in candidates if c['raw_name'] == name), {})
        source = next((c for c in printed if c['raw_name'] == name), {})
        if (
            candidate.get('raw_result') != result
            or (candidate.get('report_flag') or '') != flag
            or candidate.get('sampled_at') != DATE
            or source.get('sampled_at') is not None
            or source.get('date_printed') is not None
        ):
            raise ValueError(f'Incorrect result, flag, or collection date for synthetic row {name}')
        if result == '未检测' and candidate.get('ocr_mapping_note') != 'No measurement was performed.':
            raise ValueError('Missing review note for the unperformed test')
        if (
            result == '阴性'
            and 'Reported negative threshold: <0.1 mg/dL' not in (candidate.get('notes') or '').splitlines()
        ):
            raise ValueError('Missing strict negative threshold')


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--data-dir', type=Path, required=True, help='Directory containing config.toml')
    parser.add_argument('--binary', type=Path, default=BINARY)
    parser.add_argument('--font', type=Path, help='Chinese TrueType font or collection')
    args = parser.parse_args()
    font = args.font
    if font is None:
        fonts = subprocess.check_output(['fc-list', ':lang=zh-cn', '--format=%{file}\\n'], text=True).splitlines()
        if not fonts:
            parser.error('Supply a Chinese font with --font')
        font = Path(sorted(fonts)[0])
    with tempfile.TemporaryDirectory() as tmp:
        directory = Path(tmp).resolve()
        image = directory / 'synthetic.png'
        render(image, font)
        data = directory / 'data'
        data.mkdir(mode=0o700)
        subprocess.run(
            [
                args.binary,
                '--data-dir',
                data,
                'ocr-extract',
                '--config',
                args.data_dir.resolve() / 'config.toml',
                '--input',
                image,
                '--prompt-version',
                'v23',
                '--pages',
                '1',
                '--output',
                directory / 'results',
            ],
            check=True,
        )
        validate(json.loads((directory / 'results/v23/synthetic/run-1/page-1.json').read_text()))
    print('Synthetic Chinese OCR gate passed.')


if __name__ == '__main__':
    main()
