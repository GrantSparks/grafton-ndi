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
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PACKAGE = ROOT / 'python'
TESTS = PACKAGE / 'tests'
LOCK = ROOT / 'ci' / 'python-wheel.txt'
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
    if env['GITHUB_EVENT_NAME'] in ('pull_request', 'push') and env['GITHUB_REF_TYPE'] != 'tag':
        event = json.loads(Path(env['GITHUB_EVENT_PATH']).read_text(encoding='utf-8'))
        paths = changed_paths(event, env['GITHUB_SHA'])
        if paths is None:
            print('The checkout cannot establish the full diff. Including platform checks.')
    eligible = job == 'sdk' or env['SDK_ELIGIBLE'] == 'true'
    selected = mode(job, env['RUNNER_OS'], eligible, paths)
    print(f"Python wheel checks on {job} / {env['RUNNER_OS']}: {selected or 'off'}")
    with Path(env['GITHUB_OUTPUT']).open('a', encoding='utf-8') as output:
        print(f'mode={selected}', file=output)


def run(*args, cwd, timeout=300):
    print('+', ' '.join(map(str, args)), flush=True)
    subprocess.run(args, check=True, cwd=cwd, timeout=timeout)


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


def wheel_extension(wheel, runner):
    """Permit just the package, one extension and its distribution metadata."""
    version = tomllib.loads((PACKAGE / 'Cargo.toml').read_text(encoding='utf-8'))['package']['version']
    dist = f'grafton_ndi-{version}'
    tags = {'Linux': r'manylinux_\d+_\d+_x86_64', 'Windows': 'win_amd64', 'macOS': r'macosx_\d+_\d+_arm64'}
    if not re.fullmatch(re.escape(dist) + '-cp311-abi3-' + tags[runner] + r'\.whl', wheel.name):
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


def verify(work, wheel, runner):
    extension = wheel_extension(wheel, runner)
    with zipfile.ZipFile(wheel) as archive:
        binary = archive.extract(extension, work / 'inspect')
    run(executable(work, 'tools', 'abi3audit'), '--strict', '--summary', wheel, cwd=work)
    run(executable(work, 'tools'), '-I', __file__, 'dependencies', binary, cwd=work)
    if runner == 'Linux':
        run(executable(work, 'tools', 'auditwheel'), 'show', wheel, cwd=work)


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
    pip(work, 'download', '--require-hashes', '--only-binary=:all:', '--dest', dependencies, '-r', LOCK)
    tools = install(work, 'tools', sys.executable, *sorted(dependencies.glob('*.whl')))
    flags = ['--release'] if profile == 'platform' else []
    if runner == 'Linux':
        run('cargo', 'fmt', '--all', '--', '--check', cwd=PACKAGE)
        run('cargo', 'clippy', '--locked', *flags, '--', '-D', 'warnings', cwd=PACKAGE)
        run(executable(work, 'tools', 'ruff'), 'check', '--no-cache', '.', cwd=PACKAGE)
        run(executable(work, 'tools', 'ruff'), 'format', '--check', '.', cwd=PACKAGE)
    wheels = work / 'wheels'
    run(executable(work, 'tools', 'maturin'), 'build', *flags, '--locked', '--out', wheels,
        '--interpreter', sys.executable, cwd=PACKAGE)
    wheel, = wheels.iterdir()
    digest = hashlib.sha256(wheel.read_bytes()).hexdigest()
    verify(work, wheel, runner)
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
            installed = subprocess.check_output(
                [interpreter, '-I', '-c', 'from pathlib import Path; import grafton_ndi; '
                 'print(Path(grafton_ndi.__file__).parent)'], text=True, cwd=work).strip()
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
