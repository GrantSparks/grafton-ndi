"""Select, build and verify one installed CPython wheel on a CI runner."""

import argparse
import hashlib
import json
import os
import platform
import re
import subprocess
import sys
import time
import tomllib
import zipfile
from email.parser import BytesParser
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PACKAGE = ROOT / 'python'
TESTS = PACKAGE / 'tests'
LOCK = ROOT / 'ci' / 'python-wheel.txt'
ZIG_LOCK = ROOT / 'ci' / 'python-zig.txt'
ABI = 'cp311-abi3'
LINUX_TAGS = ('manylinux2014_x86_64', 'manylinux_2_17_x86_64')
PLATFORMS = {'Linux': 'x86_64', 'Windows': 'AMD64', 'macOS': 'arm64'}
# Recheck the platform and interpreter bounds for packaging, ABI, loader
# and toolchain changes. Other implementation changes use the Linux smoke test.
PLATFORM_FILES = {
    'Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml', '.github/workflows/rust.yml',
    'python/Cargo.toml', 'python/Cargo.lock', 'python/pyproject.toml',
    'python/src/lib.rs', 'python/src/buffer.rs', 'python/src/runtime.rs',
    'src/runtime.rs', 'src/sys.rs',
}
PLATFORM_PREFIXES = ('.cargo/', 'build', 'src/sys/', 'src/runtime/', 'ci/python', 'python/.cargo/')


def package_version():
    return tomllib.loads((PACKAGE / 'Cargo.toml').read_text(encoding='utf-8'))['package']['version']


def candidate(env, event):
    """An explicit main candidate or a full manual run with no Rust release tag."""
    if env.get('GITHUB_REF') != 'refs/heads/main':
        return False
    if env['GITHUB_EVENT_NAME'] == 'workflow_dispatch':
        return not event.get('inputs', {}).get('tag')
    if env['GITHUB_EVENT_NAME'] != 'push':
        return False
    message = (event.get('head_commit') or {}).get('message', '')
    return f'Python-Candidate: {package_version()}' in message.splitlines()


def changed_paths(event, head, directory=ROOT):
    """Compare the actual tested merge tree with its base. Missing history runs checks."""
    try:
        base = event.get('pull_request', {}).get('base', {}).get('sha') or event['before']
        if not re.fullmatch('[0-9a-f]{40}', base) or not re.fullmatch('[0-9a-f]{40}', head):
            return None
        actual = subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=directory, text=True).strip()
        if head != actual:
            return None
        diff = subprocess.check_output(
            ['git', 'diff', '--no-renames', '--name-only', '-z', base, head, '--'],
            cwd=directory, stderr=subprocess.PIPE)
        # Renamed files must be checked under both their old and new names.
        return {os.fsdecode(path) for path in diff.split(b'\0') if path}
    except (OSError, KeyError, AttributeError, TypeError, subprocess.CalledProcessError):
        return None


def mode(job, runner, sdk_eligible, paths):
    """The existing job gates already exclude drafts and verified tree reuse."""
    if runner not in PLATFORMS:
        raise ValueError(f'unexpected runner {runner}')
    if runner == 'Linux':
        if (job == 'sdk') != sdk_eligible:
            return ''
    elif job == 'sdk' or not sdk_eligible:
        return ''
    if paths is not None and all(
        p in {'README.md', 'CHANGELOG.md', 'CONTRIBUTING.md', '.gitignore'}
        or p.startswith('docs/') and p.endswith('.md') for p in paths
    ):
        return ''
    if paths is None or any(p in PLATFORM_FILES or p.startswith(PLATFORM_PREFIXES) for p in paths):
        return 'platform'
    return 'smoke' if runner == 'Linux' else ''


def select(job, env):
    paths = None
    event = json.loads(Path(env['GITHUB_EVENT_PATH']).read_text(encoding='utf-8'))
    release = candidate(env, event)
    if not release and env['GITHUB_EVENT_NAME'] in ('pull_request', 'push') and env['GITHUB_REF_TYPE'] != 'tag':
        paths = changed_paths(event, env['GITHUB_SHA'])
        if paths is None:
            print('The checkout cannot establish the full diff. Including platform checks.')
    eligible = job == 'sdk' or env['SDK_ELIGIBLE'] == 'true'
    selected = mode(job, env['RUNNER_OS'], eligible, paths)
    print(f"Python wheel checks on {job} / {env['RUNNER_OS']}: {selected or 'off'}")
    with Path(env['GITHUB_OUTPUT']).open('a', encoding='utf-8') as output:
        print(f'mode={selected}', file=output)
        if release and selected == 'platform':
            print('candidate=true', file=output)


def run(*args, cwd, timeout=300, env=None):
    print('+', ' '.join(map(str, args)), flush=True)
    subprocess.run(args, check=True, cwd=cwd, timeout=timeout, env=env)


def executable(work, environment, tool='python'):
    if os.name == 'nt':
        return work / environment / 'Scripts' / f'{tool}.exe'
    return work / environment / 'bin' / tool


def pip(work, *args):
    run(sys.executable, '-I', '-m', 'pip', '--disable-pip-version-check', '--quiet', *args, cwd=work)


def install(work, name, python, *wheels):
    target = executable(work, name)
    run(python, '-I', '-m', 'venv', '--without-pip', work / name, cwd=work)
    pip(work, '--python', target, 'install', '--no-deps', '--no-index', '--only-binary=:all:', *wheels)
    return target


def wheel_extension(wheel, runner, *, portable=False):
    """Permit just the package, one extension and its distribution metadata."""
    version = package_version()
    dist = f'grafton_ndi-{version}'
    tags = {'Linux': r'manylinux_\d+_\d+_x86_64', 'Windows': 'win_amd64', 'macOS': r'macosx_\d+_\d+_arm64'}
    if portable:
        tags['Linux'] = re.escape('.'.join(LINUX_TAGS))
    match = re.fullmatch(re.escape(f'{dist}-{ABI}-') + f'({tags[runner]})' + r'\.whl', wheel.name)
    if not match:
        raise ValueError(f'unexpected ABI or platform in {wheel.name}')
    binary = 'grafton_ndi/_native' + ('.pyd' if runner == 'Windows' else '.abi3.so')
    metadata = dist + '.dist-info/'
    expected = {binary, 'grafton_ndi/__init__.py', 'grafton_ndi/_native.pyi', 'grafton_ndi/_async.py',
                'grafton_ndi/_types.py', 'grafton_ndi/py.typed',
                *(metadata + path for path in ('WHEEL', 'METADATA', 'RECORD', 'licenses/LICENSE',
                                               'sboms/grafton-ndi-python.cyclonedx.json'))}
    with zipfile.ZipFile(wheel) as archive:
        names = archive.namelist()
        if len(names) != len(expected) or set(names) != expected:
            raise ValueError(f'unexpected wheel contents {names}')
        info = BytesParser().parsebytes(archive.read(metadata + 'WHEEL'))
        expected_tags = [f'{ABI}-{tag}' for tag in match.group(1).split('.')]
        if sorted(info.get_all('Tag', [])) != sorted(expected_tags):
            raise ValueError('WHEEL tags do not match the filename')
        print(f'Wheel members {names}')
    return binary


def inspect_dependencies(binary):
    if sys.platform == 'win32':
        import pefile
        with pefile.PE(str(binary)) as image:
            libraries = [item.dll.decode('ascii') for item in image.DIRECTORY_ENTRY_IMPORT]
            libraries.extend(item.dll.decode('ascii') for item in getattr(image, 'DIRECTORY_ENTRY_DELAY_IMPORT', ()))
    elif sys.platform == 'darwin':
        # -L includes a dylib's own LC_ID_DYLIB, which can contain the
        # distribution name grafton_ndi. A bundle may have no ID at all.
        identity = subprocess.check_output(['otool', '-X', '-D', binary], text=True).strip()
        lines = subprocess.check_output(['otool', '-X', '-L', binary], text=True).splitlines()
        libraries = [line.strip().partition(' (compatibility version ')[0] for line in lines]
        if identity in libraries:
            libraries.remove(identity)
    else:
        headers = subprocess.check_output(['readelf', '-d', binary], text=True)
        libraries = re.findall(r'\(NEEDED\).+?\[(.+?)\]', headers)
    print(f'Linked libraries {libraries}')
    if not libraries or any(re.search(r'ndi|numpy|python(?!3\.dll$)', name, re.IGNORECASE) for name in libraries):
        raise ValueError('missing dependency evidence or unexpected direct linkage')


def check_glibc(versions):
    """Inspect actual ELF requirements even when the filename promises 2.17."""
    names = re.findall(r'\bName:\s+GLIBC_(\S+)', versions)
    if not names or any(not re.fullmatch(r'\d+(?:\.\d+)+', name) for name in names):
        raise ValueError('missing or unknown GLIBC version requirements')
    newest = max(tuple(map(int, name.split('.'))) for name in names)
    if newest > (2, 17):
        raise ValueError(f'newer GLIBC dependency than 2.17: {newest}')
    print('Highest required GLIBC version', '.'.join(map(str, newest)))


def verify(work, wheel, runner, portable):
    extension = wheel_extension(wheel, runner, portable=portable)
    with zipfile.ZipFile(wheel) as archive:
        binary = archive.extract(extension, work / 'inspect')
    run(executable(work, 'tools', 'abi3audit'), '--strict', '--summary', wheel, cwd=work)
    run(executable(work, 'tools'), '-I', __file__, 'dependencies', binary, cwd=work)
    if runner == 'Linux':
        run(executable(work, 'tools', 'auditwheel'), 'show', wheel, cwd=work)
        if portable:
            check_glibc(subprocess.check_output(['readelf', '-W', '--version-info', binary], text=True))


def package_path(python, package, work):
    return Path(subprocess.check_output(
        [python, '-I', '-c', 'import importlib, sys; from pathlib import Path; '
         'print(Path(importlib.import_module(sys.argv[1]).__file__).parent)', package],
        text=True, cwd=work).strip())


def offline(work, python):
    run(python, '-I', '-m', 'unittest', 'discover', '-v', '-s', TESTS, '-p', 'test_[bo]*.py', cwd=work)


def build(work, env):
    runner, profile = env['RUNNER_OS'], env['WHEEL_MODE']
    if platform.machine() != PLATFORMS[runner] or profile not in ('smoke', 'platform'):
        raise ValueError(f'unexpected wheel target {runner} {profile} {platform.machine()}')
    if any(env.get(key) for key in ('NDI_SDK_DIR', 'NDI_RUNTIME_DIR_V6', 'GRAFTON_NDI_EXPECTED_RUNTIME')):
        raise RuntimeError('build the wheel before provisioning any SDK')
    work.mkdir()
    dependencies = work / 'dependencies'
    portable = runner == 'Linux' and profile == 'platform'
    requirements = ['-r', LOCK]
    if portable:
        requirements.extend(['-r', ZIG_LOCK])
    pip(work, 'download', '--require-hashes', '--only-binary=:all:', '--dest', dependencies, *requirements)
    tools = install(work, 'tools', sys.executable, *sorted(dependencies.glob('*.whl')))
    flags = ['--release'] if profile == 'platform' else []
    if runner == 'Linux':
        run('cargo', 'fmt', '--all', '--', '--check', cwd=PACKAGE)
        run('cargo', 'clippy', '--locked', *flags, '--', '-D', 'warnings', cwd=PACKAGE)
        run(executable(work, 'tools', 'ruff'), 'check', '--no-cache', '.', cwd=PACKAGE)
        run(executable(work, 'tools', 'ruff'), 'format', '--check', '.', cwd=PACKAGE)
    wheels = work / 'wheels'
    build_env = env.copy()
    if portable:
        flags.extend(['--zig', '--compatibility', 'manylinux_2_17'])
        build_env['PATH'] = str(package_path(tools, 'ziglang', work)) + os.pathsep + env['PATH']
    run(executable(work, 'tools', 'maturin'), 'build', *flags, '--locked', '--out', wheels,
        '--interpreter', sys.executable, cwd=PACKAGE, env=build_env)
    wheel, = wheels.iterdir()
    digest = hashlib.sha256(wheel.read_bytes()).hexdigest()
    verify(work, wheel, runner, portable)
    base = install(work, 'base', sys.executable, wheel)
    offline(work, base)
    numpy, = dependencies.glob('numpy-*.whl')
    arrays = install(work, 'arrays', sys.executable, wheel, numpy)
    run(arrays, '-I', '-m', 'unittest', 'discover', '-v', '-s', TESTS, '-p', 'test_numpy.py', cwd=work)
    if profile == 'platform':
        for version, key in [('3.11', 'PYTHON_FLOOR'), ('3.15', 'PYTHON_LATEST')]:
            python = install(work, version, env[key], wheel)
            actual = subprocess.check_output(
                [python, '-I', '-c', 'import sys; print(f"{sys.version_info.major}.{sys.version_info.minor}")'],
                text=True, cwd=work).strip()
            if actual != version:
                raise ValueError(f'expected CPython {version}, got {actual}')
            offline(work, python)
    if runner == 'Linux':
        # Imported site packages can hide stub diagnostics. Check the
        # installed package as an explicit input in both environments.
        for interpreter in (base, arrays):
            installed = package_path(interpreter, 'grafton_ndi', work)
            run(tools, '-I', '-m', 'mypy', '--strict', '--python-executable', interpreter,
                installed, PACKAGE / 'examples', TESTS / 'typing_consumer.py', cwd=work)
        run(base, '-I', TESTS / 'scripted.py', cwd=work)
        run('valgrind', '--tool=memcheck', '--error-exitcode=99', '--leak-check=no',
            base, '-I', '-m', 'unittest', 'discover', '-s', TESTS, '-p', 'test_buffers.py', cwd=work)
    if list(wheels.iterdir()) != [wheel] or hashlib.sha256(wheel.read_bytes()).hexdigest() != digest:
        raise ValueError('wheel changed during installation or tests')
    print(f'Tested {wheel.name} SHA-256 {digest}')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest='command', required=True)
    commands.add_parser('select').add_argument('job', choices=['sdk', 'test'])
    commands.add_parser('build')
    commands.add_parser('dependencies').add_argument('binary', type=Path)
    args = parser.parse_args()
    if args.command == 'select':
        select(args.job, os.environ)
    elif args.command == 'dependencies':
        inspect_dependencies(args.binary)
    else:
        start = time.monotonic()
        build(Path(os.environ['RUNNER_TEMP']) / 'grafton-python', os.environ)
        print(f'Wheel build and offline checks took {time.monotonic() - start:.1f} seconds')


if __name__ == '__main__':
    main()
