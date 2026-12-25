#!/usr/bin/env python3
"""Prepare a verified Python release from one full main CI attempt, without building.

Run from a clean checkout of the tested commit. Only --publish-reviewed
can create a release, and only if the fresh manifest matches the one reviewed.
"""

import argparse
import base64
import csv
import hashlib
import io
import itertools
import json
import re
import shutil
import subprocess
import tempfile
import tomllib
import zipfile
from datetime import datetime, timezone
from email.parser import BytesParser
from pathlib import Path

from python_wheel import ABI, LINUX_TAGS, PACKAGE, package_version, wheel_extension
from release import crate_version
from verified_tree import GitHub, WORKFLOW, checked_out_tree, positive_id

REPOSITORY = 'GrantSparks/grafton-ndi'
MANIFEST = 'manifest.json'
# Only these optimized jobs own release artifacts.
TARGETS = {
    'Linux-X64': ('sdk (linux-x64 standard-6.4)', LINUX_TAGS),
    'macOS-ARM64': ('test (macos-15)', ('macosx_11_0_arm64',)),
    'Windows-X64': ('test (windows-2025)', ('win_amd64',)),
}
BUILD = 'Check the installed Python wheel'
UPLOAD = 'Preserve the tested Python wheel'
LINUX_CHECKS = ('Check the Python wheel on glibc 2.17', 'Test runner leaves loopback networking only',
                'Python discovery and media on isolated loopback')


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def validate_run(run, run_id):
    if (run['id'] != run_id or run['path'] != WORKFLOW or run['event'] not in ('push', 'workflow_dispatch')
            or run['head_branch'] != 'main' or run['repository']['full_name'] != REPOSITORY
            or run['head_repository']['id'] != run['repository']['id']
            or run['status'] != 'completed' or run['conclusion'] != 'success'
            or not positive_id(run['run_attempt'])):
        raise ValueError('expected a successful main CI run from this repository')
    commit = run['head_sha']
    tree = checked_out_tree(commit)
    if run['head_commit']['id'] != commit or run['head_commit']['tree_id'] != tree:
        raise ValueError('run does not match the tested commit and tree')
    return tree


def successful_job(jobs, run, name, steps):
    matches = [job for job in jobs if job['name'] == name]
    if len(matches) != 1:
        raise ValueError(f'expected one {name} job')
    job, = matches
    if (job['status'] != 'completed' or job['conclusion'] != 'success' or not positive_id(job['id'])
            or any(job[key] != run[field] for key, field in (
                ('run_id', 'id'), ('run_attempt', 'run_attempt'), ('head_sha', 'head_sha')))):
        raise ValueError(f'{name} did not succeed on the same revision and attempt')
    for step in steps:
        if [s['conclusion'] for s in job['steps'] if s['name'] == step] != ['success']:
            raise ValueError(f'missing proof of {name} / {step}')
    return job['id']


def select_artifacts(artifacts, run):
    """Keep the newest upload per platform and require its receipt in the gated job."""
    prefix = 'grafton-ndi-python-'
    selected = {}
    seen = set()
    for item in artifacts:
        name = item['name']
        if not name.startswith(prefix):
            continue
        target, _, number = name[len(prefix):].rpartition('-')
        if (target not in TARGETS or name in seen or not positive_id(item['id'])
                or not re.fullmatch(r'[1-9][0-9]*', number) or int(number) > run['run_attempt']):
            raise ValueError(f'unexpected or duplicate artifact {name}')
        seen.add(name)
        attempt = int(number)
        if target not in selected or attempt > selected[target][0]:
            selected[target] = attempt, item
    if selected.keys() != TARGETS.keys() or len({item['id'] for _, item in selected.values()}) != len(TARGETS):
        raise ValueError('expected one distinct, current artifact for every platform')
    for _, item in selected.values():
        name = item['name']
        if item['expired'] is not False or datetime.fromisoformat(item['expires_at']) <= datetime.now(timezone.utc):
            raise ValueError(f'expired artifact {name}')
        proof = item['workflow_run']
        if (proof['id'] != run['id'] or proof['head_sha'] != run['head_sha'] or proof['head_branch'] != 'main'
                or proof['repository_id'] != run['repository']['id']
                or proof['head_repository_id'] != run['repository']['id']):
            raise ValueError(f'artifact {name} belongs to a different run or revision')
    return selected


def wheel_bytes(data, item, filename, log):
    # A failed-job rerun carries successful jobs into the new attempt with
    # their original logs. Only those logs can vouch for an earlier upload.
    uploads = re.findall(rb'(?m)^\S+Z Artifact (grafton-ndi-python-\S+) successfully finalized\. '
                         rb'Artifact ID ([0-9]+)\r?$', log)
    if uploads != [(item['name'].encode(), str(item['id']).encode())]:
        raise ValueError(f'{filename} does not match the successful job upload')
    if len(data) != item['size_in_bytes'] or 'sha256:' + sha256(data) != item['digest']:
        raise ValueError(f"artifact {item['id']} checksum or size mismatch")
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        if archive.namelist() != [filename]:
            raise ValueError(f'expected exactly {filename} in the artifact')
        wheel = archive.read(filename)
    tested = re.findall(rb'(?m)^\S+Z Tested (\S+) SHA-256 ([a-f0-9]{64})\r?$', log)
    if tested != [(filename.encode(), sha256(wheel).encode())]:
        raise ValueError(f'{filename} does not match its installed-wheel test log')
    return wheel


def verify_payload(archive, version, rust):
    """Check every member, including source, distribution metadata and the Rust SBOM."""
    dist = f'grafton_ndi-{version}.dist-info/'
    record = dist + 'RECORD'
    rows = list(csv.reader(io.StringIO(archive.read(record).decode('utf-8'))))
    expected = [[record, '', '']]
    for name in archive.namelist():
        if name == record:
            continue
        data = archive.read(name)
        digest = base64.urlsafe_b64encode(hashlib.sha256(data).digest()).decode('ascii').rstrip('=')
        expected.append([name, 'sha256=' + digest, str(len(data))])
    if sorted(rows) != sorted(expected):
        raise ValueError('wheel RECORD does not match all members')
    metadata = archive.read(dist + 'METADATA')
    headers = BytesParser().parsebytes(metadata)
    project = tomllib.loads((PACKAGE / 'pyproject.toml').read_text(encoding='utf-8'))['project']
    if (headers.get_all('Name') != [project['name']] or headers.get_all('Version') != [version]
            or [v.replace(' ', '') for v in headers.get_all('Requires-Python', [])] != [project['requires-python']]):
        raise ValueError('distribution identity or Python version mismatch')
    sbom = json.loads(archive.read(dist + 'sboms/grafton-ndi-python.cyclonedx.json'))
    binding = sbom['metadata']['component']
    if (binding['name'] != 'grafton-ndi-python' or binding['version'] != version or
            [c['version'] for c in sbom['components'] if c['name'] == 'grafton-ndi'] != [rust]):
        raise ValueError('binding or Rust version mismatch in SBOM')
    for name in archive.namelist():
        if name.endswith(('.py', '.pyi', 'py.typed', '/LICENSE')):
            source = PACKAGE / ('LICENSE' if name.endswith('/LICENSE') else name)
            if archive.read(name) != source.read_bytes():
                raise ValueError(f'{name} differs from the tested checkout')
    return metadata, project['requires-python']


def existing_release(api, tag):
    # A draft can reserve a version before its tag exists.
    for page in itertools.count(1):
        releases = api.json(f'releases?per_page=100&page={page}')
        for release in releases:
            if release['tag_name'] == tag:
                return release
        if len(releases) < 100:
            return None


def ensure_unused(api, tag):
    refs = api.json(f'git/matching-refs/tags/{tag}')
    if any(ref['ref'] == f'refs/tags/{tag}' for ref in refs) or existing_release(api, tag):
        raise ValueError(f'{tag} is already reserved')


def prepare(api, run_id, stage):
    version, rust = package_version(), crate_version()
    if not re.fullmatch(r'\d+\.\d+\.\d+', version):
        raise ValueError('expected a stable Python package version')
    tag = f'python-v{version}'
    run = api.json(f'actions/runs/{run_id}')
    tree = validate_run(run, run_id)
    ensure_unused(api, tag)
    attempt = run['run_attempt']
    jobs = api.json(f'actions/runs/{run_id}/attempts/{attempt}/jobs?per_page=100')
    artifacts = api.json(f'actions/runs/{run_id}/artifacts?per_page=100')
    if jobs['total_count'] != len(jobs['jobs']) or artifacts['total_count'] != len(artifacts['artifacts']):
        raise ValueError('incomplete CI job or artifact inventory')
    gate = successful_job(jobs['jobs'], run, 'required-ci', ('Every job this event requires succeeded',))
    selected = select_artifacts(artifacts['artifacts'], run)
    wheels = []
    common_metadata = None
    for target, (job_name, tags) in TARGETS.items():
        build_attempt, item = selected[target]
        runner = target.split('-')[0]
        checks = (BUILD, UPLOAD) + (LINUX_CHECKS if runner == 'Linux' else ())
        job = successful_job(jobs['jobs'], run, job_name, checks)
        filename = f'grafton_ndi-{version}-{ABI}-{".".join(tags)}.whl'
        data = wheel_bytes(api.read(f"actions/artifacts/{item['id']}/zip"), item, filename,
                           api.read(f'actions/jobs/{job}/logs'))
        wheel = stage / filename
        wheel.write_bytes(data)
        wheel_extension(wheel, runner, portable=True)
        with zipfile.ZipFile(wheel) as archive:
            metadata, requires_python = verify_payload(archive, version, rust)
        if common_metadata is not None and metadata != common_metadata:
            raise ValueError('package metadata differs across platforms')
        common_metadata = metadata
        wheels.append({'filename': filename, 'sha256': sha256(data), 'platform_tags': list(tags),
                       'job_id': job, 'build_attempt': build_attempt,
                       'artifact_id': item['id'], 'artifact_digest': item['digest']})
    manifest = {'repository': REPOSITORY, 'tag': tag, 'version': version, 'rust_version': rust,
                'requires_python': requires_python,
                'abi': ABI, 'commit': run['head_sha'], 'tree': tree, 'run_id': run_id, 'attempt': attempt,
                'required_ci_job_id': gate, 'wheels': wheels}
    (stage / MANIFEST).write_bytes((json.dumps(manifest, indent=2, sort_keys=True) + '\n').encode())
    sums = ''.join(f'{sha256(path.read_bytes())}  {path.name}\n' for path in sorted(stage.iterdir()))
    (stage / 'SHA256SUMS').write_bytes(sums.encode())
    return manifest


def publish(api, stage, reviewed, manifest):
    if (stage / MANIFEST).read_bytes() != reviewed.read_bytes():
        raise ValueError('the verified candidate differs from the reviewed manifest')
    tag = manifest['tag']
    assets = sorted(stage.iterdir())
    expected = {path.name: 'sha256:' + sha256(path.read_bytes()) for path in assets}
    notes = (f"CPython {manifest['requires_python']} with grafton-ndi {manifest['rust_version']}. "
             f"Install the NDI runtime separately for live operations.\n\n"
             f"[Install instructions](https://github.com/{REPOSITORY}/blob/{manifest['commit']}/python/README.md) "
             f"and [verified CI](https://github.com/{REPOSITORY}/actions/runs/{manifest['run_id']}).")
    ensure_unused(api, tag)
    subprocess.run(['gh', 'release', 'create', tag, '--repo', REPOSITORY, '--draft', '--latest=false',
                    '--target', manifest['commit'], '--title', f"Python {manifest['version']}",
                    '--notes', notes, *assets], check=True)
    draft = existing_release(api, tag)
    if (not draft or not draft['draft'] or draft['target_commitish'] != manifest['commit']
            or {a['name']: a['digest'] for a in draft['assets']} != expected):
        raise ValueError(f'could not verify uploaded assets. Inspect the unpublished draft {tag}')
    subprocess.run(['gh', 'release', 'edit', tag, '--repo', REPOSITORY, '--draft=false', '--latest=false'], check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('run', type=int)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument('--output', type=Path, help='dry run, write verified assets to a new directory')
    mode.add_argument('--publish-reviewed', type=Path, metavar='MANIFEST', help='publish only the reviewed candidate')
    args = parser.parse_args()
    if not positive_id(args.run):
        parser.error('expected a positive workflow run ID')
    subprocess.run(['git', 'diff', '--exit-code', '--quiet', 'HEAD', '--'], check=True)
    api = GitHub(REPOSITORY)
    with tempfile.TemporaryDirectory() as directory:
        stage = Path(directory)
        manifest = prepare(api, args.run, stage)
        if args.output:
            shutil.copytree(stage, args.output)
            print(f"Dry run for {manifest['tag']}. Verified assets in {args.output}")
        else:
            publish(api, stage, args.publish_reviewed, manifest)


if __name__ == '__main__':
    main()
