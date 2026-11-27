"""Restore a version 1 or 2 export into a new directory with a disabled account."""

import argparse
import csv
import json
import os
import re
import shutil
import sqlite3
import sys
import zipfile
import zlib
from pathlib import Path

import check_export
import restore_queries as queries

SCHEMA = Path(__file__).resolve().parents[1] / 'backend_api/database/schema.sql'


def restore(archive_path, destination, username, max_bytes):
    check_export.require(destination.is_absolute(), 'Destination must be absolute')
    check_export.require(re.fullmatch('[a-z0-9_.@-]{3,64}', username) is not None, 'Invalid restoration username')
    # Keep the same open file description through audit and restoration.
    with archive_path.open('rb') as source:
        audit = check_export.audit(source, max_bytes)
        source.seek(0)
        with zipfile.ZipFile(source) as archive:
            manifest = check_export.read_object(archive, 'manifest.json')
            revision = manifest.get('data_revision')
            created = manifest.get('created_at')
            check_export.require(
                type(revision) is int and 0 <= revision < 2**63 and type(created) is int and 0 <= created < 2**63,
                'Invalid archive metadata',
            )
            # mkdir is exclusive. Never reuse or remove an existing destination.
            destination.mkdir(mode=0o700)
            try:
                database = destination / 'database.sqlite'
                with database.open('xb') as stream:
                    os.chmod(stream.fileno(), 0o600)
                draft_path = destination / 'draft.sqlite'
                with draft_path.open('xb') as stream:
                    os.chmod(stream.fileno(), 0o600)
                draft_connection = sqlite3.connect(draft_path)
                try:
                    draft_connection.executescript((SCHEMA.parent / 'draft_schema.sql').read_text())
                finally:
                    draft_connection.close()
                connection = sqlite3.connect(database)
                connection.execute('ATTACH DATABASE ? AS draft', (str(draft_path),))
                try:
                    connection.execute(queries.FOREIGN_KEYS)
                    connection.executescript(SCHEMA.read_text())
                    connection.execute('BEGIN IMMEDIATE')
                    connection.execute(queries.DEFER_KEYS)
                    connection.execute(queries.CREATE_OWNER, (manifest['user_id'], username, created, revision))
                    limitations = []
                    skipped = set(manifest.get('skipped_processing', []))
                    if manifest['version'] == 1:
                        limitations.append(
                            'Version 1 omits named report definitions and draft edit provenance. Ambiguous drafts require human review.'
                        )
                    for table in sorted(audit["tables"]):
                        definitions = queries.columns(connection, table)
                        expected = [
                            dict(name=name, sqlite_type=kind, not_null=bool(required), primary_key_position=key)
                            for name, kind, required, key in definitions
                        ]
                        if table == 'observations' and manifest['version'] == 2:
                            expected.append(
                                dict(name='ocr_revision', sqlite_type='INTEGER', not_null=False, primary_key_position=0)
                            )
                        check_export.require(
                            manifest['table_columns'][table] == expected,
                            'Archive columns differ from the initial schema',
                        )
                        fields = [definition[0] for definition in definitions]
                        statement = queries.insert(table, fields)
                        for row in check_export.rows(archive, table + '.jsonl'):
                            target = statement
                            insert_fields = fields
                            if table == 'observations':
                                if manifest['database_schema_version'] == 8:
                                    if row['status'] == 'confirmed':
                                        row['status'] = 'submitted'
                                    elif row['status'] == 'rejected':
                                        row['status'] = 'pending'
                                        row['current_revision'] += 1
                                        payload = check_export.parse_json(row['payload_json'])
                                        payload['ocr_mapping_note'] = (
                                            'Previously excluded. Review before submitting. '
                                            + (payload.get('ocr_mapping_note') or '')
                                        )
                                        row['payload_json'] = json.dumps(payload, ensure_ascii=False)
                                if row['status'] == 'pending':
                                    row.setdefault('ocr_revision', 0)
                                    insert_fields = [*fields, 'ocr_revision']
                                    target = queries.insert('report_drafts', insert_fields)
                            if (
                                table == 'raw_files'
                                and row['processing_path']
                                and (manifest['version'] == 1 or row['processing_path'] in skipped)
                            ):
                                limitations.append(
                                    f"File {row['file_id']} retains its original. The archive omits its processing JPEG."
                                )
                                row['processing_path'] = row['processing_sha256'] = None
                            connection.execute(target, [row[field] for field in insert_fields])
                    check_export.require(connection.execute(queries.CHECK_DRAFT_OWNERS).fetchone()[0] == 0, "Restored draft ownership is invalid")
                    interrupted = connection.execute(queries.CANCEL_ANALYSIS).rowcount
                    connection.execute(queries.REQUEUE_DAILY_VIEWS)
                    check_export.require(
                        not connection.execute(queries.CHECK_KEYS).fetchall(), 'Restored foreign keys are invalid'
                    )
                    check_export.require(
                        all(
                            connection.execute(query).fetchall() == [('ok',)]
                            for query in (queries.CHECK_DATABASE, queries.CHECK_DRAFT_DATABASE)
                        ),
                        'Restored database is invalid',
                    )
                    for member in archive.infolist():
                        if not member.filename.startswith(('raw/', 'derived/')):
                            continue
                        output = destination / member.filename
                        output.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
                        with archive.open(member) as incoming, output.open('xb') as outgoing:
                            os.chmod(outgoing.fileno(), 0o600)
                            shutil.copyfileobj(incoming, outgoing, length=1024 * 1024)
                            outgoing.flush()
                            os.fsync(outgoing.fileno())
                    connection.execute(queries.SET_VERSION)
                    connection.commit()
                finally:
                    connection.close()
                result = dict(
                    status='restored',
                    database_schema_version=9,
                    tables=audit['tables'],
                    original_files=audit['original_files'],
                    account_status='disabled',
                    interrupted_analyses=interrupted,
                    limitations=limitations,
                    notes=[
                        'Set a new password and enable the account before use.',
                        'Sessions, worker jobs, exports and provider secrets are not restored.',
                        'Source originals, current records and completed analyses retain their contents.',
                    ],
                )
                receipt = destination / 'restore.json'
                with receipt.open('x') as stream:
                    os.chmod(stream.fileno(), 0o600)
                    json.dump(result, stream, indent=2)
                return result
            except BaseException:
                # The exclusive mkdir above proves that this invocation owns this directory.
                shutil.rmtree(destination)
                raise


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('archive', type=Path)
    parser.add_argument('--destination', required=True, type=Path)
    parser.add_argument('--username', required=True)
    parser.add_argument('--max-bytes', required=True, type=int)
    args = parser.parse_args()
    try:
        result = restore(args.archive, args.destination, args.username, args.max_bytes)
    except (
        OSError,
        ValueError,
        KeyError,
        TypeError,
        EOFError,
        csv.Error,
        sqlite3.Error,
        zipfile.BadZipFile,
        zlib.error,
        RuntimeError,
        NotImplementedError,
    ):
        print(json.dumps(dict(status='failed', error='restore_failed')), file=sys.stderr)
        return 1
    print(json.dumps(result))
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
