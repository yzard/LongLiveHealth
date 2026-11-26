"""Public business routes have an explicit active or shipped-client consumer."""

import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
ROUTES = ROOT / 'src/backend_api/routes.rs'
source = ROUTES.read_text()
routes = set(re.findall(r'"(/(?:api/v1/[^" ]+|longlivehealth.apk|downloads/longlivehealth.apk))"', source))
callers = {}
files = [p for root in ('src/shared', 'src/ios', 'src/android/Swift') for p in (ROOT / root).rglob('*.swift')]
for file in files:
    for match in re.finditer(r'\b(?:request|post|action|download)\(\s*"([^"\\]+)"', file.read_text()):
        path = match[1]
        if '/' in path:
            callers.setdefault('/api/v1/' + path, set()).add(str(file.relative_to(ROOT)))
# These paths interpolate the identifier or one of the three supported track formats.
dynamic = {
    '/api/v1/files/{file_id}/download': ('src/shared/Application/AppModel.swift', 'files/\\(id)/download'),
    '/api/v1/exports/{export_id}/download': ('src/shared/UI/ExportSection.swift', 'exports/\\(id)/download'),
    **{
        '/api/v1/wellness/import/'
        + kind: ('src/shared/UI/TrainingImportsView.swift', 'wellness/import/\\(file.format)')
        for kind in ('gpx', 'tcx', 'fit')
    },
}
for route, (file, literal) in dynamic.items():
    assert literal in (ROOT / file).read_text(), f'Missing dynamic caller: {route}'
    callers[route] = {file}
# Match the executable router matrix to the shipped Swift callers before adding web consumers.
matrix = (ROOT / 'tests/backend_api/fixtures/mobile_contract.txt').read_text().splitlines()
mobile = {'/api/v1/' + row.split()[1]: row.split()[0] for row in matrix if row and not row.startswith('#')}
assert mobile.keys() == callers.keys(), f'Mobile matrix differs from Swift: {mobile.keys() ^ callers.keys()}'
methods = dict(re.findall(r'"(/api/v1/[^"]+)",\s*(post|get)\(', source))
for route, method in mobile.items():
    assert methods[route].upper() == method, f'Mobile method mismatch: {method} {route}'
# The initial Android install is explicitly served to a browser before the app is installed.
callers['/longlivehealth.apk'] = {'Initial Android installation download'}
# The browser still calls these routes after the mobile Trends redesign.
web = (ROOT / 'src/frontend/app.mjs').read_text()
for path in (
    'analysis/create',
    'analysis/get',
    'analysis/list',
    'analysis/retry',
    'server/status',
    'wellness/review',
    'wellness/timeline',
):
    assert f"post('{path}'" in web
    callers['/api/v1/' + path] = {'Browser UI'}
# These are documented API operations retained for programmatic clients.
api = (ROOT / 'docs/api.md').read_text()
for path in ('analysis/feedback', 'wellness/coach'):
    assert f'| {path} |' in api or f'| `{path}` |' in api
    callers['/api/v1/' + path] = {'Documented public API'}
assert not routes - callers.keys(), f'Routes without documented consumers: {sorted(routes - callers.keys())}'
assert not callers.keys() - routes, f'Consumer calls without server routes: {sorted(callers.keys() - routes)}'
print(f'Public API inventory passed: {len(routes)} routes, each with an explicit caller or installation purpose')
if __name__ == '__main__' and '--write-inventory' in __import__('sys').argv:
    target = ROOT / 'docs/reviews/2026-10-31-mobile-api-inventory.md'
    target.write_text(
        '# Mobile API inventory\n\nBoth clients compile the shared application and UI sources below. Platform health bridges use the same connect/sync/coverage endpoints. Downloads are GET; business operations are POST. Internal calculation functions are not additional API routes.\n\n| Route | Caller |\n| --- | --- |\n'
        + ''.join('| `' + route + '` | ' + ', '.join(sorted(callers[route])) + ' |\n' for route in sorted(routes))
    )
