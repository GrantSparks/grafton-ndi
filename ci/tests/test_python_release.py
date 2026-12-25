"""Exercise promotion with in-memory CI results and tiny wheel archives."""

import base64
import hashlib
import io
import json
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import python_release as release

SHA, TREE = 'a' * 40, 'b' * 40


def archive(files):
    output = io.BytesIO()
    with zipfile.ZipFile(output, 'w', compression=zipfile.ZIP_DEFLATED) as wheel:
        for name, data in files.items():
            wheel.writestr(name, data)
    return output.getvalue()


def distribution(runner, version, rust, *, bad_record=False, metadata_version=None):
    dist = f'grafton_ndi-{version}.dist-info/'
    tags = release.TARGETS[runner][1]
    filename = f'grafton_ndi-{version}-{release.ABI}-{".".join(tags)}.whl'
    suffix = '.pyd' if runner.startswith('Windows') else '.abi3.so'
    files = {'grafton_ndi/_native' + suffix: b'extension'}
    for name in ('_types.py', '_async.py', '__init__.py', '_native.pyi', 'py.typed'):
        path = 'grafton_ndi/' + name
        files[path] = (release.PACKAGE / path).read_bytes()
    files[dist + 'licenses/LICENSE'] = (release.PACKAGE / 'LICENSE').read_bytes()
    files[dist + 'WHEEL'] = ''.join(f'Tag: {release.ABI}-{tag}\n' for tag in tags).encode()
    files[dist + 'METADATA'] = (f'Name: grafton-ndi\nVersion: {metadata_version or version}\n'
                                'Requires-Python: >=3.11, <3.16\n').encode()
    files[dist + 'sboms/grafton-ndi-python.cyclonedx.json'] = json.dumps({
        'metadata': {'component': {'name': 'grafton-ndi-python', 'version': version}},
        'components': [{'name': 'grafton-ndi', 'version': rust}],
    }).encode()
    rows = []
    for name, data in files.items():
        digest = base64.urlsafe_b64encode(hashlib.sha256(data).digest()).decode().rstrip('=')
        rows.append(f'{name},sha256={digest},{len(data)}')
    files[dist + 'RECORD'] = ('\n'.join(rows + [dist + 'RECORD,,']) + '\n').encode()
    if bad_record:
        files['grafton_ndi/_native' + suffix] = b'changed'
    return filename, archive(files)


class Candidate:
    def __init__(self):
        self.run = {
            'id': 42, 'run_attempt': 2, 'status': 'completed', 'conclusion': 'success',
            'path': release.WORKFLOW, 'event': 'push', 'head_branch': 'main', 'head_sha': SHA,
            'repository': {'id': 10, 'full_name': release.REPOSITORY}, 'head_repository': {'id': 10},
            'head_commit': {'id': SHA, 'tree_id': TREE},
        }
        self.jobs, self.items, self.downloads = [], [], {}
        self.tags, self.releases = [], []
        self.job('required-ci', ['Every job this event requires succeeded'])
        for target, (name, _) in release.TARGETS.items():
            extra = release.LINUX_CHECKS if target.startswith('Linux') else ()
            job = self.job(name, (release.BUILD, release.UPLOAD, *extra))
            filename, data = distribution(target, release.package_version(), release.crate_version())
            artifact = archive({filename: data})
            upload = f'grafton-ndi-python-{target}-2'
            self.downloads[f'actions/artifacts/{job + 10}/zip'] = artifact
            self.downloads[f'actions/jobs/{job}/logs'] = (
                f'2026-01-01T00:00:00Z Tested {filename} SHA-256 {release.sha256(data)}\r\n'
                f'2026-01-01T00:00:01Z Artifact {upload} successfully finalized. Artifact ID {job + 10}\r\n'
            ).encode()
            self.items.append({
                'id': job + 10, 'name': upload,
                'digest': 'sha256:' + release.sha256(artifact), 'size_in_bytes': len(artifact),
                'expired': False, 'expires_at': '2100-01-01T00:00:00Z',
                'workflow_run': {'id': 42, 'head_branch': 'main', 'head_sha': SHA,
                                 'repository_id': 10, 'head_repository_id': 10},
            })

    def job(self, name, steps):
        job = len(self.jobs) + 1
        self.jobs.append({
            'name': name, 'id': job, 'run_id': 42, 'run_attempt': 2,
            'head_sha': SHA, 'status': 'completed', 'conclusion': 'success',
            'steps': [{'name': s, 'conclusion': 'success'} for s in steps],
        })
        return job

    def json(self, path):
        return {
            'actions/runs/42': self.run,
            'actions/runs/42/attempts/2/jobs?per_page=100': {'total_count': len(self.jobs), 'jobs': self.jobs},
            'actions/runs/42/artifacts?per_page=100': {'total_count': len(self.items), 'artifacts': self.items},
            'git/matching-refs/tags/python-v' + release.package_version(): self.tags,
            'releases?per_page=100&page=1': self.releases,
        }[path]

    def read(self, path):
        return self.downloads[path]


class Release(unittest.TestCase):
    def setUp(self):
        self.stage = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.enterContext(patch.object(release, 'checked_out_tree', return_value=TREE))
        self.api = Candidate()

    def test_dry_run_copies_exact_bytes_without_publishing(self):
        with patch.object(release.subprocess, 'run') as command:
            result = release.prepare(self.api, 42, self.stage)
            command.assert_not_called()
        self.assertEqual(json.loads((self.stage / 'manifest.json').read_bytes()), result)
        self.assertEqual((result['commit'], result['tree'], result['attempt']), (SHA, TREE, 2))
        self.assertEqual(len(result['wheels']), 3)
        for item in result['wheels']:
            name = item['filename']
            with zipfile.ZipFile(io.BytesIO(self.api.read(f"actions/artifacts/{item['artifact_id']}/zip"))) as z:
                self.assertEqual(z.read(name), (self.stage / name).read_bytes())
            self.assertIn(f"{item['sha256']}  {name}\n", (self.stage / 'SHA256SUMS').read_text())

    def test_failed_job_retry_keeps_only_uploads_proven_by_the_successful_attempt(self):
        # Linux reran and uploaded again. GitHub retained the other jobs' logs.
        rerun = self.api.items[0]
        old = dict(rerun, id=99, name=rerun['name'][:-1] + '1', expired=True)
        self.api.items.insert(0, old)
        for job, item in enumerate(self.api.items[2:], 3):
            original = item['name']
            item['name'] = original[:-1] + '1'
            key = f'actions/jobs/{job}/logs'
            self.api.downloads[key] = self.api.downloads[key].replace(original.encode(), item['name'].encode())
        result = release.prepare(self.api, 42, self.stage)
        self.assertEqual(result['attempt'], 2)
        self.assertEqual([w['build_attempt'] for w in result['wheels']], [2, 1, 1])
        self.assertEqual([w['artifact_id'] for w in result['wheels']], [12, 13, 14])

        # The previous Linux upload cannot replace a missing retry, even
        # with identical wheel bytes, run, commit, tree and package version.
        self.api.items.remove(rerun)
        old['expired'] = False
        self.api.downloads['actions/artifacts/99/zip'] = self.api.downloads['actions/artifacts/12/zip']
        with self.assertRaisesRegex(ValueError, 'successful job upload'):
            release.prepare(self.api, 42, self.stage)

    def test_rejects_wrong_revision_event_attempt_or_gate(self):
        for change in (
            lambda c: c.run.update(event='pull_request'),
            lambda c: c.run.update(head_branch='other'),
            lambda c: c.run['head_commit'].update(tree_id=SHA),
            lambda c: c.run.update(conclusion='failure'),
            lambda c: c.jobs[0].update(conclusion='skipped'),
            lambda c: c.jobs[1].update(run_attempt=1),
            lambda c: c.jobs[2].update(head_sha=TREE),
            lambda c: c.jobs[1]['steps'][-1].update(conclusion='skipped'),
            lambda c: c.jobs[1]['steps'].pop(),
            lambda c: c.jobs[1]['steps'].pop(2),
            lambda c: c.items.pop(),
            lambda c: c.items.append(c.items[0]),
            lambda c: c.items[0].update(name='grafton-ndi-python-Linux-X64-3'),
            lambda c: c.items[1].update(name='grafton-ndi-python-macOS-ARM64-0'),
            lambda c: c.items[0].update(expired=True),
            lambda c: c.items[0].update(expires_at='2000-01-01T00:00:00Z'),
            lambda c: c.items[0]['workflow_run'].update(head_sha=TREE),
            lambda c: c.items[0].update(digest='sha256:' + '0' * 64),
            lambda c: c.downloads.update({'actions/jobs/2/logs': c.downloads['actions/jobs/2/logs'].splitlines()[1]}),
            lambda c: c.downloads.update({'actions/jobs/2/logs': c.downloads['actions/jobs/2/logs'].splitlines()[0]}),
            lambda c: c.downloads.update({'actions/jobs/2/logs': c.downloads['actions/jobs/2/logs'].replace(
                b'Artifact ID 12', b'Artifact ID 99')}),
        ):
            with self.subTest(line=change.__code__.co_firstlineno):
                candidate = Candidate()
                change(candidate)
                with self.assertRaises(ValueError):
                    release.prepare(candidate, 42, self.stage)

    def test_rejects_reused_public_version_or_draft(self):
        tag = 'python-v' + release.package_version()
        self.api.tags.append({'ref': 'refs/tags/' + tag})
        with self.assertRaisesRegex(ValueError, 'reserved'):
            release.prepare(self.api, 42, self.stage)
        self.api.tags.clear()
        self.api.releases.append({'tag_name': tag, 'draft': True})
        with self.assertRaisesRegex(ValueError, 'reserved'):
            release.prepare(self.api, 42, self.stage)

    def test_rejects_inconsistent_wheel_even_with_valid_outer_hash(self):
        for options in ({'bad_record': True}, {'metadata_version': 'wrong'}, {'rust': 'wrong'}):
            kwargs = {'rust': release.crate_version(), **options}
            _, data = distribution('Linux-X64', release.package_version(), **kwargs)
            with self.subTest(options=options), zipfile.ZipFile(io.BytesIO(data)) as wheel:
                with self.assertRaises(ValueError):
                    release.verify_payload(wheel, release.package_version(), release.crate_version())

    def test_changed_manifest_cannot_be_published(self):
        result = release.prepare(self.api, 42, self.stage)
        with patch.object(release.subprocess, 'run') as command, self.assertRaisesRegex(ValueError, 'reviewed'):
            release.publish(self.api, self.stage, self.stage / 'SHA256SUMS', result)
        command.assert_not_called()

    def test_only_publish_after_draft_digests_match(self):
        result = release.prepare(self.api, 42, self.stage)
        reviewed = self.stage / 'manifest.json'
        for corrupt in (True, False):
            self.api.releases.clear()
            calls = []

            def simulate_gh(args, *, check):
                self.assertTrue(check)
                self.assertEqual(args[:2], ['gh', 'release'])
                self.assertEqual(args[3], result['tag'])
                self.assertIn('--latest=false', args)
                calls.append(args[2])
                if args[2] == 'create':
                    self.assertIn('--draft', args)
                    self.assertEqual(args[args.index('--target') + 1], SHA)
                    assets = [{'name': p.name, 'digest': 'sha256:' + release.sha256(p.read_bytes())}
                              for p in args if isinstance(p, Path)]
                    if corrupt:
                        assets[0]['digest'] = 'sha256:' + '0' * 64
                    self.api.releases.append({'tag_name': result['tag'], 'draft': True,
                                              'target_commitish': SHA, 'assets': assets})
                else:
                    self.assertIn('--draft=false', args)

            with self.subTest(corrupt=corrupt), patch.object(release.subprocess, 'run', simulate_gh):
                if corrupt:
                    with self.assertRaisesRegex(ValueError, 'unpublished draft'):
                        release.publish(self.api, self.stage, reviewed, result)
                    self.assertEqual(calls, ['create'])
                else:
                    release.publish(self.api, self.stage, reviewed, result)
                    self.assertEqual(calls, ['create', 'edit'])
