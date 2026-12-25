"""Find and snapshot one exact name on a running asyncio loop."""

import argparse
import asyncio

import grafton_ndi as ndi


async def snapshot(source: ndi.Source) -> ndi.VideoFrame | None:
    async with ndi.AsyncReceiver(source) as rx:
        async with asyncio.timeout(2.0):
            return await rx.capture_video(timeout=1.5)


async def main(name: str) -> None:
    async with ndi.AsyncFinder() as finder:
        source = await finder.find_source_by_name(name, timeout=2)
    if source is None:
        raise SystemExit("Source not found")
    frame = await snapshot(source)
    if frame is not None:
        print(frame.frame_rate, frame.width, frame.height, frame.timestamp)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("name", help="Full source name as printed by discover.py")
    asyncio.run(main(parser.parse_args().name))
