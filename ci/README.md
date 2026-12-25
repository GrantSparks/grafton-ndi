# Build and test from source

For library installation, SDK requirements and supported platforms, start with
[setup](../docs/setup.md). The [examples](../examples/README.md) exercise sending,
receiving, image encoding, async adapters and recording.

## Pull request checks

Open a draft pull request while iterating. The `draft-ci` check runs the lint,
documentation, and build checks on Linux along with the SDK-free library tests
(`cargo test --locked --lib --all-features`).

Mark the batch ready for review to start the full checks. Wait for
`required-ci` on the current merge candidate before merging. A push to a
ready PR starts a fresh full run. Converting it back to draft cancels the
in-progress full run and starts the draft checks. If another PR changes the
base while the full run is in progress, update the branch and verify the
combined tree before merging so `main` can reuse the result.

## Running the checks locally

CI builds the API reference and checks documentation links and examples once
in its cached lint job. Pushes to `main` upload that HTML for GitHub Pages;
the deployment job publishes it only after `required-ci` succeeds. Pull
requests, manual CI runs and release-tag runs validate docs without publishing.
Pages write permissions are confined to the deployment job, which runs no
repository scripts. A run skips deployment when its commit is no longer the
tip of `main`. Release events keep the Pages job disabled.

A push to `main` can reuse full validation from a successful same-repository
pull request. CI checks the tested tree against the new `main` tree and verifies
the GitHub-signed synthetic merge and the successful SDK checks for that run
attempt. Lint still checks the merged checkout and builds its Pages artifact.
If the evidence is missing or differs, the push runs the full matrix. Use the
manual CI workflow for a fresh full run on an existing commit.

Use the pinned Rust toolchain with Clippy and rustfmt:

```sh
python -m unittest discover -s ci/tests
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
for features in "" image-encoding tokio smol advanced file-io advanced,file-io; do
    cargo clippy --locked --all-targets --no-default-features ${features:+--features "$features"} -- -D warnings
done
cargo test --locked --package xtask
for features in "" image-encoding tokio smol advanced file-io advanced,file-io; do
    RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps --no-default-features ${features:+--features "$features"}
done
RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps --all-features
python ci/docs.py --compile --rustdoc target/doc
cargo build --locked --examples --all-features
cargo test --locked --no-fail-fast --all-features
scope_dir="${RUNNER_TEMP:-target/ci}"
mkdir -p "$scope_dir"
cargo test --locked --no-fail-fast -- --list > "$scope_dir/default-tests.txt"
python ci/sdk_test_scope.py --scope fixed-graph --inventory "$scope_dir/default-tests.txt" --output "$scope_dir/default-skips.txt"
scope_args=()
while IFS= read -r argument; do scope_args+=("$argument"); done < "$scope_dir/default-skips.txt"
cargo test --locked --no-fail-fast -- "${scope_args[@]}"
scope_dir="${RUNNER_TEMP:-target/ci}"
mkdir -p "$scope_dir"
cargo test --locked --no-fail-fast --no-default-features --features file-io -- --list > "$scope_dir/file-tests.txt"
python ci/sdk_test_scope.py --scope fixed-graph --inventory "$scope_dir/file-tests.txt" --output "$scope_dir/file-skips.txt"
scope_args=()
while IFS= read -r argument; do scope_args+=("$argument"); done < "$scope_dir/file-skips.txt"
cargo test --locked --no-fail-fast --no-default-features --features file-io -- "${scope_args[@]}"
```

Tests that require an unavailable NDI runtime report a skip. Runtime
initialization errors still fail. A successful SDK-free run therefore does
not establish native transport coverage. The configured platform/runtime
matrix is in [the CI workflow](../.github/workflows/rust.yml); execution results
are available in [GitHub Actions](https://github.com/GrantSparks/grafton-ndi/actions/workflows/rust.yml).

The all-feature pass owns three internal compiler fixtures whose nested Cargo
commands explicitly select the default or Advanced-only graph. The later default
and File-only passes still compile their full configurations and run their
feature-specific tests and doctests. Their inventories omit only those three
repeated fixture executions, with exact-name guards in `sdk_test_scope.py`.
Unknown tests remain included.

Native SDK CI has 17 primary configurations and six compatibility roles. Each
compatibility direction runs independently of the primary SDK checks, retaining
both baseline editions, runtime identity checks, peer settings and isolation.
Each header/feature/target build has a primary owner for its compiler and pure
value checks. Compatibility roles use the helper's `runtime` scope to omit those
audited repeated cases while retaining native tests, doctests and unknown tests.
The synthetic-header matrix has one current Advanced compiler-host owner per
platform; older Advanced and Windows x86 rows do not repeat that same host build.
SDK files, generated bindings and SDK-derived binaries stay on their runner.

When adding or changing a test, leave it included unless its inputs prove that
an existing owner covers it. Add exact names and the source rationale to
[`sdk_test_scope.py`](sdk_test_scope.py) only after that audit. The helper
rejects missing, duplicate, colliding or mismatched inventory entries. Its
`select` mode validates named Miri, Memcheck and measurement groups against an
inventory before returning exact test names. Workflow guards require the owner.
SDK-private caches and artifacts are excluded.

The Linux test job also runs the manual measurement fixtures with `--ignored`
in release mode. Its configurable image sweep uses one 64×64 BGRA input and
JPEG output; the fixed workspace and allocator measurements keep their full
inputs. Their printed measurements describe that runner, not a performance
threshold. This SDK-free measurement step is optional locally:

```sh
GRAFTON_NDI_SIZES=64x64 GRAFTON_NDI_FORMATS=Bgra GRAFTON_NDI_CONTENTS=photographic GRAFTON_NDI_OUTPUTS=jpeg85 cargo test --locked --release --all-features --lib -- --ignored --test-threads=1
```

### Python wheels

[`python_wheel.py`](python_wheel.py) selects one Linux build for changes that
can affect the [Python package](../python/README.md). The Standard 6.4 x64
job owns it when SDK jobs run. Otherwise the Ubuntu test job runs the
SDK-free checks. The existing draft and verified-tree decisions apply to
both. Only a confirmed documentation-only or ignore-file diff can omit
these steps. Packaging, ABI, loader or toolchain changes, an unknown diff
and release checks use optimized builds and test the CPython version bounds.
On SDK-eligible runs those builds also run in the Windows x64 and macOS
arm64 test jobs, without an SDK.

To reproduce the Linux smoke test, start with the pinned Rust toolchain,
Clippy, rustfmt, Valgrind and CPython 3.13 with pip on a host without NDI
installed. Use a fresh temporary directory outside the checkout.

```sh
export RUNNER_TEMP="$(mktemp -d)"
RUNNER_OS=Linux WHEEL_MODE=smoke python3.13 ci/python_wheel.py build
```

For `WHEEL_MODE=platform`, also set `PYTHON_FLOOR` and `PYTHON_LATEST` to the
paths of standard CPython 3.11 and 3.15 executables. Both modes audit one
wheel, install it in clean environments with and without NumPy and run from
outside the checkout. Linux type-checks each installed package with the
examples and a consumer fixture, runs the scripted SDK
cases in separate processes and checks the buffer exporter under Memcheck.
To update the pinned wheel tools, edit [the direct requirements](python-wheel.in)
and regenerate the hash lock with
`uv pip compile --python 3.13 --only-binary=:all: --universal --no-annotate --generate-hashes --no-header ci/python-wheel.in -o ci/python-wheel.txt`.

Only the optimized Linux build installs the separate [Zig pin](python-zig.txt).
When changing it, hash the Linux x86-64 tool wheel and update that one lock.
Maturin targets manylinux 2.17. CI checks both filename and internal tags,
the extension's versioned glibc imports, its linked libraries and the stable
Python ABI. A candidate also installs the exact same wheel in the pinned
manylinux2014 image on CPython 3.11 and 3.15. The image has network access
disabled and receives only read-only mounts of the wheels, tests and
[baseline script](python-baseline.sh). This tests an older userspace on
the runner's kernel.

Only after the offline checks, stage the runtime and set the
[runtime identity variables](#runtime-identity-and-compatibility). Verify
[loopback isolation](#loopback-only-test-runs) before running the live cases.

```sh
root="$PWD"
cd "$RUNNER_TEMP/grafton-python"
export GRAFTON_NDI_REQUIRE_RUNTIME=1
"$root/ci/offline/linux.sh" "$PWD/base/bin/python" -I "$root/python/tests/loopback.py"
```

A push to `main` with a standalone `Python-Candidate: X.Y.Z` line in the
head commit message selects all three optimized wheels and the candidate
checks when `X.Y.Z` matches the Python package version. A manual CI run
on `main` with the Rust tag field blank exercises these checks even when
a push would reuse verified results. These include `loopback.py --soak`
for repeated start and stop in one process and the HD/UHD benchmarks in
[`benchmark.py`](../python/tests/benchmark.py) with the NumPy environment.
Optimized non-PR builds archive the exact audited wheels before SDK
provisioning. Only use a successful run's artifacts and compare the wheel
SHA-256 with the logged value. Artifacts expire after 14 days. Crate
publication remains separate from Python distribution.

### Prepare a Python release

Choose an unused package version in `python/Cargo.toml` and update
`python/Cargo.lock` with it. Each public version identifies one tested
set of wheels. Use a full candidate run as described above. An ordinary
smoke check or reuse of a verified tree cannot supply release artifacts.

From a clean checkout of the tested commit, use Python 3.11+ and an
authenticated GitHub CLI with read access. Set `RUN_ID` to the successful
Actions run ID. The following dry run has no remote writes.

```sh
out="$(mktemp -d)"
python3 ci/python_release.py "$RUN_ID" --output "$out/candidate"
(cd "$out/candidate" && sha256sum --check SHA256SUMS)
```

Review `manifest.json` for the commit, tree, attempt, platform tags,
artifact IDs, job IDs, Python and Rust versions and wheel digests. The
[verifier](python_release.py) checks the required gate, Linux baseline
and isolated live results, every archive digest and job hash, the wheel's
RECORD, source files, metadata and SBOM. It copies the tested wheels
directly. No rebuild or SDK installation takes place during promotion.

If a job fails, investigate it before retrying. A failed-job rerun can
reuse successful jobs from the same run and revision. The final attempt
must pass every gate and provide the successful job logs for all three
platforms. The verifier matches each logged upload name and artifact ID
to the latest upload for that platform. The manifest records the final
attempt and each wheel's original build attempt.

Only after approval, a maintainer with release access can publish the
reviewed set from the same checkout before the Actions artifacts expire.

```sh
python3 ci/python_release.py "$RUN_ID" --publish-reviewed "$out/candidate/manifest.json"
```

This rechecks the run and compares the complete manifest before creating
a draft. It verifies the uploaded assets before making the release public.
An existing tag or draft reserves the version. Inspect any failed draft
before continuing. Python tags start with `python-v` and never select the
Rust publishing workflow. Build and SDK jobs have no release permission.

After publication, verify the versioned download in a fresh virtual
environment. Set `tag`, `filename` and `sha256` from the reviewed manifest.
Use a host without the NDI runtime to check the offline import.

```sh
python3 -m venv "$out/verify"
"$out/verify/bin/python" -I -m pip install --no-index --only-binary=:all: \
  "https://github.com/GrantSparks/grafton-ndi/releases/download/$tag/$filename#sha256=$sha256"
"$out/verify/bin/python" -I -c 'import grafton_ndi as ndi; print(ndi.__version__, ndi.__rust_version__)'
```

### Updating the Rust toolchain

`rust-toolchain.toml` pins the release used by contributors and every stable CI
job. Change the toolchain file and every workflow toolchain step together in one
PR. Install that release, then re-bless the compile-contract snapshots:

```sh
TRYBUILD=overwrite cargo test --locked --all-features --test compile_contracts
# With Advanced SDK headers installed:
TRYBUILD=overwrite cargo test --locked --all-features --test advanced_contracts
```

Review every `.stderr` change and fix new Clippy findings under `-D warnings`
before merging the bump. The minimum supported version and the Miri and Apple
mobile nightlies have their own pins.

### Memory checkers

The required `miri` job checks synthetic frames, metadata, bounded SDK reads,
descriptor retention, guards and send-path aliasing with `nightly-2026-11-10`,
using both Stacked Borrows and Tree Borrows. Native tests report visible skips
under Miri; source-parsing and subprocess tests are outside its filters. The
long descriptor churn, exhaustive UTF-8 pairs and multi-megabyte copy-budget
fixtures are explicitly skipped. Smaller synthetic tests retain their exact
charges, malformed-entry handling and scan bounds. The
[`sdk_test_scope.py` selector](sdk_test_scope.py) applies the audited skips and
filters to one interpreted inventory per model. The job runs three batches
with `--exact` for bounded reads, media frames and ownership. Serial test cases
preserve the audited local and thread-local state boundaries; explicit worker
threads in the tests still run. Both borrowing models execute the same selected
cases, with a fresh process per batch. This avoids repeating interpreter startup
for every filter while keeping fixture renames from silently removing coverage.
The pinned nightly detects a
`Box`-owned `AliasableBox` regression; it does not yet support the Miri option
needed to enforce `AliasableVec`'s unique-pointer contract. Miri uses one padded
layout and one PNG encoding per format; native tests retain their full matrices.

The sender metadata lease test uses an expired contended deadline under Miri
because the pinned parking_lot_core futex arguments are rejected by its syscall
shim ([upstream issue](https://github.com/Amanieu/parking_lot/issues/542)). It
still checks cross-thread lease release, contended refusal and allocation-free
reacquisition through the real gate. Native runs check the positive wait budget.

Run a focused case locally with:

```sh
cargo +nightly-2026-11-10 miri test --locked --lib receiver::mixed_tests
MIRIFLAGS="-Zmiri-tree-borrows" cargo +nightly-2026-11-10 miri test --locked --lib receiver::mixed_tests
```

The Ubuntu `test` job runs the scripted capture fixtures and full encoder padding
matrix under Valgrind Memcheck. It traces child test processes, skips compiler
children and fails on errors. The Standard 6.3.2 Linux SDK row also checks live
padding through the loopback runner. Install Valgrind before running either recipe.

SDK-free capture and encoder padding:

```sh
runner='target.x86_64-unknown-linux-gnu.runner=["valgrind","--tool=memcheck","--error-exitcode=99","--trace-children=yes","--trace-children-skip=*/rustc,*/rustc-*"]'
cargo test --locked --no-fail-fast --all-features --config "$runner" --test mixed_capture_boundary --test frame_metadata_boundary -- --test-threads=1
memcheck_dir="${RUNNER_TEMP:-target/ci}"
mkdir -p "$memcheck_dir"
inventory="$memcheck_dir/ndi-encoder-padding-tests.txt"
selection="$memcheck_dir/ndi-encoder-padding-selected.txt"
cargo test --locked --no-fail-fast --all-features --lib -- --list > "$inventory"
python3 ci/sdk_test_scope.py select --group encoder-padding --inventory "$inventory" --output "$selection"
mapfile -t tests < "$selection"
cargo test --locked --no-fail-fast --all-features --config "$runner" --lib -- --exact "${tests[@]}" --test-threads=1
```

Live SDK padding on Linux x64:

```sh
memcheck_dir="${RUNNER_TEMP:-target/ci}"
mkdir -p "$memcheck_dir"
inventory="$memcheck_dir/ndi-sdk-padding-tests.txt"
selection="$memcheck_dir/ndi-sdk-padding-selected.txt"
GRAFTON_NDI_REQUIRE_RUNTIME=1 cargo test --locked --config ci/offline.toml --target x86_64-unknown-linux-gnu --no-fail-fast --features image-encoding --test video_padding_sdk -- --list > "$inventory"
python3 ci/sdk_test_scope.py select --group sdk-padding --inventory "$inventory" --output "$selection"
mapfile -t tests < "$selection"
GRAFTON_NDI_REQUIRE_RUNTIME=1 cargo test --locked --config ci/offline.toml --config 'target.x86_64-unknown-linux-gnu.runner=["ci/offline/linux.sh","valgrind","--tool=memcheck","--track-origins=yes","--error-exitcode=99"]' --target x86_64-unknown-linux-gnu --no-fail-fast --features image-encoding --test video_padding_sdk -- --exact "${tests[@]}" --test-threads=1
```

On Debian 12 with Valgrind 3.19 and glibc 2.36, the live SDK recipe may report
reads from glibc's loader token comparisons. Add
`"--suppressions=ci/valgrind.supp"` to its runner array on that host.

## Receiver stall diagnostics

The Standard SDK 6.4 rows for Linux x86, x64, and ARM64 and the macOS ARM64 row
with SDK 6.3.2 supervise the receiver reconnect unit case and the native
connect/capture overlap executable. The watchdog prints the test phases and
collects thread stacks before stopping a stalled test group. Linux uses GDB
and macOS uses `sample`. A timeout fails the test step.

Run the **Receiver diagnostics** workflow on the ref with the SDK pins to
investigate. Select the Linux x86, x64, ARM64, or macOS configuration. Each
job repeats only the reconnect and overlap tests under the loopback runner.
The matching `receiver-diagnostic-*` branch names also start these jobs on push.

## Test against an installed runtime

Set `NDI_RUNTIME_DIR_V6` to the native library directory. An Advanced build also
needs `NDI_SDK_DIR` pointing at its SDK and `libclang`; see
[build requirements](../docs/setup.md#build-requirements).

Require the prerequisites you intend to test so missing libraries fail rather
than skip:

```sh
GRAFTON_NDI_REQUIRE_RUNTIME=1 cargo test --locked --all-features --config ci/offline.toml
```

`GRAFTON_NDI_REQUIRE_RUNTIME` accepts comma-separated tokens:

| Token | Prerequisite |
| --- | --- |
| `1` | NDI runtime; implied by every other token |
| `advanced` | Advanced runtime and compiled Advanced declarations |
| `file` | Usable separate File library, with `file-io` enabled |
| `peer` | A second pinned SDK for cross-version transport, selected with `GRAFTON_NDI_PEER_RUNTIME`, `GRAFTON_NDI_PEER_VERSION` and `GRAFTON_NDI_PEER_EDITION` |
| `discovery-server` | Compatible runtime and SDK Discovery Server, on Linux |
| `h264-decoder` | Implies `advanced`; runtime can decode the H.264 fixture |
| `hevc-444-decoder` | Implies `advanced`; runtime can decode the HEVC 4:4:4 fixture with the 6.4 Best444 receiver |

For example, use `advanced,file` when both are installed. Unknown tokens and
requirements that the build cannot exercise are errors. The compatibility
steps promise `peer` and verify that their test inventory includes the exchange.
Decoder fixtures do
not establish compatibility with every third-party stream or hardware codec.

CI generates the synthetic H.264 and HEVC pictures in a separate job and
passes the downloaded directory to the Advanced rows as
`GRAFTON_NDI_HX_PICTURES`. Each row logs the SHA-256 of both files.
The Windows Advanced rows use the builtin headers and libclang DLL from the
same hash-verified LLVM release and log the resource path and compiler version.

For local native NDI|HX tests, leave `GRAFTON_NDI_HX_PICTURES` unset to
generate the pictures on demand with Python 3 and FFmpeg's `libx264` and
`libx265` encoders. To generate the pictures once for reuse:

```sh
python3 tests/support/generate_hx.py --output-dir target/test-data/ndi-hx
export GRAFTON_NDI_HX_PICTURES="$PWD/target/test-data/ndi-hx"
```

When you set the variable, both files must already be in that directory.

### Loopback-only test runs

Native tests create network-visible NDI objects.
[`offline.toml`](offline.toml) selects a runner on Linux and macOS. Linux uses
bubblewrap with a private loopback-only network namespace and requires
unprivileged user namespaces. macOS uses Seatbelt to restrict outbound traffic
to loopback; it permits SDK multicast-control socket options, and wildcard
listeners can still receive external traffic. Windows tests use the machine's
network. The runners do not isolate Cargo's build processes or the filesystem.

### Runtime identity and compatibility

To verify selection, set `GRAFTON_NDI_EXPECTED_RUNTIME` to the exact library
path, `GRAFTON_NDI_EXPECTED_VERSION` to its four-component version and
`GRAFTON_NDI_EXPECTED_EDITION` to `standard` or `advanced`. Clear those values
when changing runtimes. `NDI_SDK_DIR` selects build headers;
`NDI_RUNTIME_DIR_V6` selects the runtime loaded by tests.

Cross-version transport tests can use `GRAFTON_NDI_PEER_RUNTIME`,
`GRAFTON_NDI_PEER_VERSION` and `GRAFTON_NDI_PEER_EDITION` for a second runtime
with a different version. Inspect actual skips and results for your platform.

When reporting a problem, include the crate version, platform, Rust version,
Cargo features, runtime version/edition, command and error output. Do not
include SDK archives, credentials or private recordings.

## Publishing releases

Merge the crate version and dated changelog to `main`. Push the matching
`v<version>` tag to authorize publication. The workflow checks that the tag
points to a commit on `main` and names the version in that commit's Cargo
manifest.

The release uses the existing full CI result when the GitHub-signed PR merge
tree matches the tag and the recorded SDK and platform checks passed. Missing,
expired or mismatched validation runs the full workflow on the tagged commit.
The package job builds the crate from that same commit. The publishing job
requires a byte-for-byte match before it requests the crates.io token.

For a transient failure, rerun the failed jobs. Reruns use the workflow from
the original run. To retry an existing tag with the current workflow, dispatch
`rust.yml` from `main` and enter the tag. Both triggers use the same
validation and package steps. Leave the tag blank for a normal manual CI run.

```sh
gh workflow run rust.yml --ref main -f tag=v3.0.0
```

### Release controls

The crates.io trusted publisher registers this repository and `rust.yml`.
GitHub supplies that filename as the caller of the package and publishing
jobs in `publish.yml`. Keep `rust.yml` as the entry point when changing
those jobs.

The publishing job uses the `crates-io` GitHub environment. Repository
owners can give it custom deployment policies for `v*` tags and the `main`
branch used for manual retries. GitHub applies configured policies before
the publishing job can get its identity.

Write access to the release refs carries publishing authority. Review
repository access when adding maintainers or automation. Tag rulesets can
keep published tags immutable, and the repository can use branch rules or
deployment reviewers when its maintainers require separate approval.
[CODEOWNERS](../.github/CODEOWNERS) identifies the files that affect CI and
publishing.

Full SDK CI needs `NDI_SDK_SOURCES_JSON`, a scoped `NDI_SDK_ARCHIVE_TOKEN`
and `NDI_CI_RELEASED=true`.
