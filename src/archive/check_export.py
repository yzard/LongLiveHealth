"""Read and audit a version 1 or 2 export without a server or third-party packages."""

import argparse
import csv
import hashlib
import io
import itertools
import json
import re
import stat
import struct
import copy
import sys
import zipfile
import zlib
from pathlib import Path

OPTIONAL_LAB_TABLES = frozenset({"custom_lab_metrics", "lab_metric_aliases", "lab_metric_loinc_links"})

TABLES = OPTIONAL_LAB_TABLES | frozenset(
    'daily_views derived_results deleted_uploads sync_batches reports raw_files extraction_inputs extraction_outputs '
    'observations report_relations extraction_pages health_connections '
    'health_records health_originals sync_coverage analysis_runs analysis_feedback'.split()
)
MAX_JSON_BYTES = 96 * 1024 * 1024


class InvalidExport(ValueError):
    """The archive does not satisfy the supported export contract."""


def require(condition, message):
    if not condition:
        raise InvalidExport(message)


def object_pairs(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, 'Duplicate JSON field')
        result[key] = value
    return result


def invalid_constant(value):
    raise InvalidExport('Non-finite JSON number')


def parse_json(data):
    return json.loads(data, object_pairs_hook=object_pairs, parse_constant=invalid_constant)


def health_projection(record):
    if 'content_hash' in record or not record:
        return record
    record = copy.deepcopy(record)
    payload = record['payload']
    apple = payload.get('raw_archive', {}).get('format') == 'nskeyedarchiver-secure-v1'
    if apple:
        payload.pop('raw_archive')
    digest = hashlib.sha256()
    def hash_value(v):
        if v is None: digest.update(b'n')
        elif isinstance(v, bool): digest.update(b't' if v else b'f')
        elif isinstance(v, int):
            text = str(v).encode(); digest.update(b'i' + struct.pack('>Q', len(text)) + text)
        elif isinstance(v, float): digest.update(b'd' + struct.pack('>d', v))
        elif isinstance(v, str):
            text = v.encode(); digest.update(b's' + struct.pack('>Q', len(text)) + text)
        elif isinstance(v, list):
            digest.update(b'a' + struct.pack('>Q', len(v)))
            for item in v: hash_value(item)
        elif isinstance(v, dict):
            digest.update(b'o' + struct.pack('>Q', len(v)))
            for key in sorted(v): hash_value(key); hash_value(v[key])
        else: raise InvalidExport('Invalid JSON value')
    hash_value(record)
    if apple:
        for field in ('series', 'voltage_measurements', 'device', 'metadata', 'source_version', 'platform_identifier', 'start_at_precise', 'end_at_precise', 'raw_quantity'):
            payload.pop(field, None)
    return {'payload': payload, 'content_hash': digest.hexdigest()}


def safe_name(name):
    return (
        isinstance(name, str)
        and '\\' not in name
        and ':' not in name
        and all(part not in ('', '.', '..') for part in name.split('/'))
    )


def read_object(archive, name):
    with archive.open(name) as stream:
        data = stream.read(MAX_JSON_BYTES + 1)
    require(len(data) <= MAX_JSON_BYTES, 'JSON object exceeds the size limit')
    value = parse_json(data)
    require(isinstance(value, dict), 'Expected a JSON object')
    return value


def rows(archive, name):
    with archive.open(name) as stream:
        while True:
            line = stream.readline(MAX_JSON_BYTES + 1)
            if not line:
                return
            require(len(line) <= MAX_JSON_BYTES, 'JSONL row exceeds the size limit')
            value = parse_json(line)
            require(isinstance(value, dict), 'Expected a JSONL object')
            yield value


def audit(path, max_bytes):
    require(max_bytes > 0, 'The archive size limit must be positive')
    with zipfile.ZipFile(path) as archive:
        entries = archive.infolist()
        names = {entry.filename for entry in entries}
        require(len(names) == len(entries), 'Duplicate ZIP member')
        require(all(safe_name(name) for name in names), 'Unsafe ZIP member path')
        require(
            all(not stat.S_ISLNK(entry.external_attr >> 16) for entry in entries), 'Symbolic links are not supported'
        )
        require(sum(entry.file_size for entry in entries) <= max_bytes, 'Archive exceeds the uncompressed size limit')
        require('manifest.json' in names, 'Missing manifest')
        manifest = read_object(archive, 'manifest.json')
        require(manifest.get('format') == 'longlivehealth-export', 'Unknown archive format')
        require(type(manifest.get('version')) is int and manifest['version'] in (1, 2), 'Unsupported export version')
        version = manifest['version']
        require(manifest.get('database_schema_version') in (8, 9), 'Unknown database schema')
        inventory = manifest.get('members')
        require(
            isinstance(inventory, dict) and set(inventory) == names - {'manifest.json'},
            'Member inventory differs from the archive',
        )
        require(
            manifest.get('integrity')
            == dict(algorithm='sha256', scope='all_members_except_manifest', authenticity='unsigned'),
            'Unknown integrity contract',
        )
        for name, expected in inventory.items():
            require(
                isinstance(expected, dict)
                and isinstance(expected.get('sha256'), str)
                and re.fullmatch('[0-9a-f]{64}', expected['sha256'])
                and type(expected.get('byte_count')) is int,
                'Invalid member digest',
            )
            digest, size = hashlib.sha256(), 0
            with archive.open(name) as stream:
                for block in iter(lambda: stream.read(1024 * 1024), b''):
                    digest.update(block)
                    size += len(block)
            require(
                size == expected['byte_count'] and digest.hexdigest() == expected['sha256'],
                'Member digest or byte count differs',
            )
        table_counts = manifest.get('table_counts')
        tables_present = set(table_counts) if isinstance(table_counts, dict) else set()
        require(
            (
                (TABLES - OPTIONAL_LAB_TABLES <= tables_present <= TABLES)
                if version == 1
                else tables_present == TABLES | {'named_report_metrics'}
            ),
            'Invalid table counts',
        )
        require(
            isinstance(manifest.get('table_columns'), dict) and set(manifest['table_columns']) == tables_present,
            'Invalid column dictionary',
        )
        dictionary = manifest.get('field_dictionary')
        require(
            isinstance(dictionary, dict)
            and dictionary.get('version') == version
            and isinstance(dictionary.get('tables'), dict)
            and set(dictionary['tables']) == tables_present,
            'Invalid semantic field dictionary',
        )
        user = manifest.get('user_id')
        require(isinstance(user, str) and bool(user), 'Missing archive owner')
        tables = manifest.get('tables')
        expected_tables = {f'{table}.jsonl' for table in tables_present}
        require(isinstance(tables, list) and all(isinstance(t, str) for t in tables), 'Invalid table list')
        require(
            len(tables) == len(expected_tables) and set(tables) == expected_tables,
            'Table list does not match the contract',
        )
        require(expected_tables <= names, 'Missing declared table')
        require(manifest.get('csv') == 'observations.csv' and 'observations.csv' in names, 'Missing observations CSV')
        require(manifest.get('raw_directory') == 'raw/', 'Invalid raw directory')
        counts = {}
        # Retain only the indexes needed for cross-record checks.
        files, reports, observations, revisions, health = set(), {}, {}, set(), {}
        raw_references, health_references = {}, []
        processing_members = set()
        skipped = manifest.get('skipped_processing', [])
        require(
            isinstance(skipped, list) and all(isinstance(path, str) for path in skipped),
            'Invalid skipped processing list',
        )
        skipped_paths = set(skipped)
        require(len(skipped_paths) == len(skipped) and not skipped_paths & names, 'Invalid skipped processing member')
        for table in sorted(tables_present):
            count = 0
            columns = None
            definitions = manifest['table_columns'][table]
            require(isinstance(definitions, list) and bool(definitions), 'Missing column definitions')
            require(
                all(
                    isinstance(d, dict)
                    and isinstance(d.get('name'), str)
                    and d.get('sqlite_type') in ('TEXT', 'INTEGER', 'REAL', 'BLOB')
                    and type(d.get('not_null')) is bool
                    and type(d.get('primary_key_position')) is int
                    for d in definitions
                ),
                'Invalid column definitions',
            )
            columns = {d['name'] for d in definitions}
            require(len(columns) == len(definitions), 'Duplicate column definition')
            definition = dictionary['tables'][table]
            require(
                isinstance(definition, dict)
                and isinstance(definition.get('meaning'), str)
                and isinstance(definition.get('fields'), dict)
                and set(definition['fields']) == columns
                and all(isinstance(text, str) and text for text in definition['fields'].values()),
                'Semantic dictionary differs from the column dictionary',
            )
            for row in rows(archive, f'{table}.jsonl'):
                if columns is not None:
                    require(set(row) == columns, 'Row fields differ from the column dictionary')
                count += 1
                require(row.get('user_id') == user, 'Record owner differs from manifest')
                if table == 'raw_files':
                    key = row.get('file_id')
                    require(isinstance(key, str) and key not in files, 'Invalid file ID')
                    files.add(key)
                    raw_path = row.get('relative_path')
                    require(isinstance(raw_path, str), 'Missing original file path')
                    require(raw_path not in raw_references, 'Duplicate original reference')
                    require(
                        isinstance(row.get('sha256'), str) and re.fullmatch('[0-9a-f]{64}', row['sha256']),
                        'Invalid original digest',
                    )
                    require(type(row.get('byte_count')) is int and row['byte_count'] > 0, 'Invalid original size')
                    raw_references[raw_path] = (row['sha256'], row['byte_count'])
                    if version == 2:
                        processing = row.get('processing_path')
                        digest = row.get('processing_sha256')
                        require((processing is None) == (digest is None), 'Incomplete processing copy reference')
                        if processing is not None:
                            require(
                                processing == f'derived/{user}/{key}/input.jpg' and len(processing.split('/')) == 4,
                                'Invalid processing copy path',
                            )
                            if processing in skipped_paths:
                                skipped_paths.remove(processing)
                                continue
                            require(
                                processing in inventory
                                and inventory[processing]['byte_count'] > 0
                                and inventory[processing]['sha256'] == digest,
                                'Invalid processing copy digest',
                            )
                            processing_members.add(processing)
                elif table == 'reports':
                    key = row.get('report_id')
                    require(isinstance(key, str) and key not in reports, 'Invalid report ID')
                    reports[key] = row.get('file_id')
                elif table == 'observations':
                    if version == 2:
                        revision = row.get('ocr_revision')
                        require(
                            (row.get('status') == 'submitted' and revision is None)
                            or (
                                row.get('status') == 'pending'
                                and type(revision) is int
                                and type(row.get('current_revision')) is int
                                and 0 <= revision <= row['current_revision']
                            ),
                            'Invalid draft ownership revision',
                        )
                    key = row.get('observation_id')
                    require(isinstance(key, str) and key not in observations, 'Invalid observation ID')
                    require(
                        isinstance(row.get('report_id'), str) and type(row.get('current_revision')) is int,
                        'Invalid observation reference',
                    )
                    observations[key] = (row['report_id'], row['current_revision'])
                    revisions.add((key, row['current_revision']))
                elif table == 'health_records':
                    key = tuple(row.get(k) for k in ('platform', 'source_id', 'record_id'))
                    require(all(isinstance(v, str) for v in key) and key not in health, 'Invalid health record key')
                    health[key] = row
                elif table == 'health_originals':
                    key = tuple(row.get(k) for k in ('platform', 'source_id', 'record_id'))
                    require(all(isinstance(v, str) for v in key), 'Invalid health revision key')
                    raw_path = row.get('raw_path')
                    require(isinstance(raw_path, str), 'Missing health original path')
                    offset, length = row.get('raw_offset'), row.get('raw_length')
                    framed = type(offset) is int and offset >= 0 and type(length) is int and 0 < length <= 40 * 1024 * 1024
                    require(framed or (offset is None and length is None), 'Invalid original frame bounds')
                    require(raw_path not in raw_references or (framed and raw_references[raw_path] == (None, None)), 'Duplicate original reference')
                    raw_references[raw_path] = (None, None)
                    health_references.append((key, raw_path, row.get('raw_id'), offset, length))
            counts[table] = count
        require(all(value in files for value in reports.values()), 'Report refers to a missing file')
        require(
            all(report in reports and (key, revision) in revisions for key, (report, revision) in observations.items()),
            'Observation refers to a missing report or current revision',
        )
        require(all(key in observations for key, _ in revisions), 'Orphan observation revision')
        original_ids = set()
        # Sequential reads avoid repeatedly decompressing a multi-gigabyte category.
        ordered = sorted(health_references, key=lambda item: (item[1], item[3] if item[3] is not None else -1))
        for raw_path, references in itertools.groupby(ordered, key=lambda item: item[1]):
            require(raw_path in names, 'Missing health original')
            with archive.open(raw_path) as stream:
                for key, _, raw_id, offset, length in references:
                    require(key in health, 'Orphan health original')
                    require(isinstance(raw_id, str) and raw_id not in original_ids, 'Invalid original ID')
                    original_ids.add(raw_id)
                    if offset is None:
                        original = parse_json(stream.read())
                    else:
                        require(stream.tell() == offset, 'Noncontiguous or duplicate original frame')
                        prefix = stream.read(8)
                        require(len(prefix) == 8 and int.from_bytes(prefix, 'little') == length, 'Original frame length differs')
                        payload = stream.read(length)
                        require(len(payload) == length, 'Truncated original frame')
                        original = parse_json(payload)
                    require(isinstance(original, dict), 'Invalid original JSON')
                    require(tuple(original.get(k) for k in ('source_id', 'record_id')) == key[1:], 'Original identity differs')
                    if health[key].get('raw_id') == raw_id:
                        expected = health_projection(original)
                        stored = parse_json(health[key]['payload_json'])
                        # These values are rebuildable chart indexes, not source payload.
                        # The manifest still verifies the complete exported database bytes.
                        for field in ('chart_components', 'chart_at'):
                            if field not in expected.get('payload', {}):
                                stored.get('payload', {}).pop(field, None)
                        require(expected == stored, 'Current original differs from projection')
                require(not stream.read(1), 'Unindexed bytes in original archive')
        require(all(row.get('deleted') == 1 or row.get('raw_id') in original_ids for row in health.values()), 'Current original is missing')
        require(
            all(
                type(manifest['table_counts'][table]) is int and manifest['table_counts'][table] == count
                for table, count in counts.items()
            ),
            'Table counts differ from the manifest',
        )
        require(not skipped_paths, 'Skipped processing path has no matching file')
        expected = expected_tables | {'manifest.json', 'observations.csv'} | raw_references.keys() | processing_members
        require(names == expected, 'Missing or undeclared archive members')
        for raw_path, (digest, size) in raw_references.items():
            parts = raw_path.split('/')
            require(
                len(parts) == 4
                and parts[0] == 'raw'
                and re.fullmatch(r'[a-z0-9_-]{1,180}', parts[2]) is not None
                and parts[1] == user,
                'Original path differs from archive owner',
            )
            actual_digest = hashlib.sha256()
            actual_size = 0
            with archive.open(raw_path) as stream:
                for block in iter(lambda: stream.read(1024 * 1024), b''):
                    actual_digest.update(block)
                    actual_size += len(block)
            if digest is not None:
                require(isinstance(digest, str) and re.fullmatch('[0-9a-f]{64}', digest), 'Invalid original digest')
                require(type(size) is int and size > 0, 'Invalid original size')
                require(
                    actual_digest.hexdigest() == digest and actual_size == size,
                    'Original digest or byte count does not match',
                )
            else:
                require(size is None and raw_path.endswith(('.json', '.frames')), 'Missing original digest')
        with archive.open('observations.csv') as stream:
            reader = csv.DictReader(io.TextIOWrapper(stream, encoding='utf-8', newline=''))
            require(
                reader.fieldnames is not None and {'observation_id', 'revision'} <= set(reader.fieldnames),
                'Invalid observations CSV header',
            )
            csv_revisions = set()
            for row in reader:
                require(None not in row and all(v is not None for v in row.values()), 'Invalid observations CSV row')
                key = (row['observation_id'], int(row['revision']))
                require(key in revisions and key not in csv_revisions, 'CSV revision differs from JSONL')
                csv_revisions.add(key)
            require(csv_revisions == revisions, 'CSV omits observation revisions')
        return {
            'status': 'passed',
            'format_version': version,
            'tables': counts,
            'member_sha256_checked': len(names) - 1,
            'original_files': len(raw_references),
            'document_sha256_checked': counts['raw_files'],
            'health_payloads_checked': counts['health_originals'],
            'limits': [
                'This checks archive consistency, not medical validity or authenticity.',
                'The manifest is unsigned and cannot establish authenticity.',
                'This is not a restore tool or a complete relational schema audit.',
                (
                    'Version 1 omits processing copies.'
                    if version == 1
                    else 'Processing copies use their stored SHA-256 digest.'
                ),
            ],
        }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('archive', type=Path)
    parser.add_argument('--max-bytes', type=int, required=True, help='Maximum total uncompressed archive bytes')
    args = parser.parse_args()
    try:
        result = audit(args.archive, args.max_bytes)
    except (
        OSError,
        ValueError,
        KeyError,
        TypeError,
        zipfile.BadZipFile,
        RuntimeError,
        NotImplementedError,
        EOFError,
        csv.Error,
        zlib.error,
    ) as error:
        # Archive contents can contain health data. Do not print parser input or paths.
        reason = str(error) if isinstance(error, InvalidExport) else 'Cannot read archive data'
        print(json.dumps({'status': 'failed', 'reason': reason}), file=sys.stderr)
        return 1
    print(json.dumps(result, indent=2))
    return 0


if __name__ == '__main__':
    sys.exit(main())
