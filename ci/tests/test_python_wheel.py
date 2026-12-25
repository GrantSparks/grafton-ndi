"""The wheel stays inside the existing aggregate and job trust decisions."""

import json
import subprocess
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import python_wheel as wheel


class Selection(unittest.TestCase):
    def test_candidate_checks_require_a_deliberate_main_run(self):
        main = {'GITHUB_EVENT_NAME': 'push', 'GITHUB_REF': 'refs/heads/main'}
        message = f'Integrate the batch\n\nPython-Candidate: {wheel.package_version()}'
        event = {'head_commit': {'message': message}}
        self.assertTrue(wheel.candidate(main, event))
        self.assertFalse(wheel.candidate(main, {'head_commit': {'message': message + '0'}}))
        self.assertFalse(wheel.candidate(main, {}))
        self.assertFalse(wheel.candidate(dict(main, GITHUB_EVENT_NAME='pull_request'), event))
        self.assertFalse(wheel.candidate(dict(main, GITHUB_REF='refs/tags/v3.2.0'), event))
        manual = dict(main, GITHUB_EVENT_NAME='workflow_dispatch')
        self.assertTrue(wheel.candidate(manual, {'inputs': {'tag': ''}}))
        self.assertFalse(wheel.candidate(manual, {'inputs': {'tag': 'v3.2.0'}}))

    def test_exactly_one_linux_owner_for_every_relevant_change(self):
        for path in ('src/finder.rs', 'src/sys/bindings.rs', 'src/sys/declarations.rs', 'build_apple.rs',
                     'python/src/receiver.rs', 'python/tests/scripted_async.py', 'python/pyproject.toml',
                     'python/Cargo.lock', 'Cargo.lock', 'Cargo.toml', '.cargo/config.toml',
                     'tests/support/fake_finder.rs', 'ci/tests/test_workflows.py', '.github/workflows/rust.yml',
                     'xtask/src/main.rs', 'new-path'):
            for eligible in (True, False):
                with self.subTest(path=path, eligible=eligible):
                    owners = [job for job in ('test', 'sdk') if wheel.mode(job, 'Linux', eligible, {path})]
                    self.assertEqual(owners, ['sdk' if eligible else 'test'])

    def test_release_and_platform_checks_stay_on_their_hosts(self):
        for paths in (None, {'python/Cargo.toml'}, {'python/src/buffer.rs'}, {'src/runtime.rs'}):
            self.assertEqual(wheel.mode('sdk', 'Linux', True, paths), 'platform')
            for runner in ('Windows', 'macOS'):
                self.assertEqual(wheel.mode('test', runner, True, paths), 'platform')
                self.assertFalse(wheel.mode('sdk', runner, True, paths))
                self.assertFalse(wheel.mode('test', runner, False, paths))
                self.assertFalse(wheel.mode('test', runner, True, {'src/receiver.rs'}))
        self.assertEqual(wheel.mode('sdk', 'Linux', True, {'src/receiver.rs'}), 'smoke')
        self.assertEqual(wheel.mode('test', 'Linux', False, None), 'platform')

    def test_only_proven_unrelated_changes_are_omitted(self):
        docs = {'README.md', 'docs/usage.md', 'CHANGELOG.md'}
        for eligible in (True, False):
            for job in ('sdk', 'test'):
                self.assertFalse(wheel.mode(job, 'Linux', eligible, docs))
        for path in ('python/README.md', 'docs/generator.py', 'ci/README.md'):
            self.assertTrue(wheel.mode('sdk', 'Linux', True, docs | {path}))
        self.assertIsNone(wheel.changed_paths({}, 'a' * 40))
        self.assertIsNone(wheel.changed_paths({'before': '--help'}, 'a' * 40))

    def test_checkout_history_and_both_sides_of_renames(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)

            def git(*args):
                return subprocess.check_output(['git', '-c', 'user.name=Test', '-c', 'user.email=test@example.org',
                                                '-c', 'commit.gpgsign=false', *args], cwd=root, text=True).strip()

            git('init', '-q')
            (root / 'src').mkdir()
            (root / 'src' / 'lib.rs').write_text('example', encoding='utf-8')
            git('add', '.')
            git('commit', '-qm', 'base')
            base = git('rev-parse', 'HEAD')
            git('mv', 'src/lib.rs', 'README.md')
            git('commit', '-qm', 'move')
            head = git('rev-parse', 'HEAD')
            for event in ({'pull_request': {'base': {'sha': base}}}, {'before': base}):
                self.assertEqual(wheel.changed_paths(event, head, root), {'README.md', 'src/lib.rs'})
                self.assertIsNone(wheel.changed_paths(event, base, root))
            self.assertIsNone(wheel.changed_paths({'before': 'a' * 40}, head, root))

    def test_output_for_eligible_and_ineligible_prs(self):
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / 'output'
            event = Path(directory) / 'event'
            event.write_text(json.dumps({}), encoding='utf-8')
            env = {'RUNNER_OS': 'Linux', 'GITHUB_SHA': 'b' * 40, 'GITHUB_REF_TYPE': 'branch',
                   'GITHUB_EVENT_NAME': 'pull_request', 'GITHUB_EVENT_PATH': str(event), 'GITHUB_OUTPUT': str(output)}
            with patch.object(wheel, 'changed_paths', return_value={'src/finder.rs'}):
                wheel.select('test', dict(env, SDK_ELIGIBLE='true'))
                wheel.select('sdk', env)
                wheel.select('test', dict(env, SDK_ELIGIBLE='false'))
                wheel.select('sdk', dict(env, GITHUB_EVENT_NAME='workflow_dispatch'))
            self.assertEqual(output.read_text().splitlines(), ['mode=', 'mode=smoke', 'mode=smoke', 'mode=platform'])


class Artifact(unittest.TestCase):
    def test_linux_binary_floor(self):
        wheel.check_glibc('Name: GLIBC_2.9\nName: GLIBC_2.17')
        for invalid in ('', 'Name: GLIBC_PRIVATE', 'Name: GLIBC_ABI_DT_RELR', 'Name: GLIBC_2.17.1',
                        'Name: GLIBC_2.9\nName: GLIBC_2.28'):
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                wheel.check_glibc(invalid)

    def test_macos_distinguishes_install_name_from_dependencies(self):
        module = '@rpath/grafton_ndi._native.abi3.so'
        system = '/usr/lib/libSystem.B.dylib'
        vendor = '/Library/Frameworks/Video SDK/libndi.6.dylib'

        def inspect(identity, *names):
            def otool(command, *, text):
                self.assertTrue(text)
                self.assertEqual(command[:2], ['otool', '-X'])
                if command[2] == '-D':
                    return identity + '\n'
                self.assertEqual(command[2], '-L')
                return ''.join(f'\t{name} (compatibility version 1.0.0, current version 1.0.0)\n' for name in names)

            with patch.object(sys, 'platform', 'darwin'), patch.object(subprocess, 'check_output', otool):
                wheel.inspect_dependencies(Path('_native.abi3.so'))

        inspect(module, module, '/usr/lib/libiconv.2.dylib', system)
        inspect('', system)
        with self.assertRaises(ValueError):
            inspect(module, module)
        with self.assertRaises(ValueError):
            inspect(module, module, system, vendor)
        with self.assertRaises(ValueError):
            inspect('', vendor, system)

    def archive(self, directory, tags, *, metadata=None, abi='cp311-abi3'):
        dist = 'grafton_ndi-' + wheel.package_version()
        path = Path(directory) / f'{dist}-{abi}-{".".join(tags)}.whl'
        with zipfile.ZipFile(path, 'w') as archive:
            for name in ('__init__.py', '_types.py', '_async.py', 'py.typed', '_native.abi3.so', '_native.pyi'):
                archive.writestr('grafton_ndi/' + name, b'')
            for name in ('METADATA', 'RECORD', 'licenses/LICENSE', 'sboms/grafton-ndi-python.cyclonedx.json'):
                archive.writestr(dist + '.dist-info/' + name, b'')
            if metadata is None:
                metadata = [f'{abi}-{tag}' for tag in tags]
            archive.writestr(dist + '.dist-info/WHEEL', ''.join(f'Tag: {tag}\n' for tag in metadata))
        return path

    def test_portable_wheel_needs_both_matching_tags(self):
        supported = ['manylinux2014_x86_64', 'manylinux_2_17_x86_64']
        with tempfile.TemporaryDirectory() as directory:
            def verify(tags, **options):
                path = self.archive(directory, tags, **options)
                return wheel.wheel_extension(path, 'Linux', portable=True)

            self.assertEqual(verify(supported), 'grafton_ndi/_native.abi3.so')
            for tags in (supported[:1], supported[1:], [supported[0], 'manylinux_2_17_aarch64'],
                         ['manylinux_2_34_x86_64'], ['linux_x86_64'], [*supported, 'linux_x86_64']):
                with self.subTest(tags=tags), self.assertRaises(ValueError):
                    verify(tags)
            for metadata in ([], ['cp311-abi3-linux_x86_64'], ['cp311-abi3-' + supported[0]] * 2,
                             ['cp310-abi3-' + tag for tag in supported]):
                with self.subTest(metadata=metadata), self.assertRaises(ValueError):
                    verify(supported, metadata=metadata)
            with self.assertRaises(ValueError):
                verify(supported, abi='cp311-cp311')

    def test_foreign_wheels_and_unexpected_files_fail(self):
        with tempfile.TemporaryDirectory() as directory:
            path = self.archive(directory, ['manylinux_2_34_x86_64'])
            self.assertEqual(wheel.wheel_extension(path, 'Linux'), 'grafton_ndi/_native.abi3.so')
            with self.assertRaises(ValueError):
                wheel.wheel_extension(path, 'Windows')
            with zipfile.ZipFile(path, 'a') as archive:
                archive.writestr('grafton_ndi/libndi.so.6', b'')
            with self.assertRaises(ValueError):
                wheel.wheel_extension(path, 'Linux')
