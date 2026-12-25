"""List distinct NDI endpoints over a two-second discovery window."""

import grafton_ndi as ndi


def main() -> None:
    with ndi.Runtime() as runtime:
        print(
            f"grafton-ndi {ndi.__rust_version__}, {runtime.edition} {runtime.raw_version}"
        )
        with ndi.Finder(show_local_sources=True, runtime=runtime) as finder:
            sources = finder.find_sources(timeout=2.0)
    for source in sources:
        print(source.name, source.address)


if __name__ == "__main__":
    main()
