#!/usr/bin/env python3
"""TCP proxy on 127.0.0.1 that adds a one-way delay, for benchmarking."""
import asyncio
import sys

LISTEN, TARGET, DELAY = int(sys.argv[1]), int(sys.argv[2]), float(sys.argv[3]) / 1000


async def pipe(reader, writer):
    loop = asyncio.get_running_loop()
    queue = asyncio.Queue(maxsize=4096)

    async def send():
        while (item := await queue.get()) is not None:
            due, data = item
            if (wait := due - loop.time()) > 0:
                await asyncio.sleep(wait)
            writer.write(data)
            await writer.drain()
        writer.close()

    sender = asyncio.create_task(send())
    try:
        while data := await reader.read(65536):
            await queue.put((loop.time() + DELAY, data))
    except ConnectionError:
        pass
    await queue.put(None)
    await sender


async def handle(reader, writer):
    server_reader, server_writer = await asyncio.open_connection("127.0.0.1", TARGET)
    await asyncio.gather(
        pipe(reader, server_writer), pipe(server_reader, writer), return_exceptions=True
    )


async def main():
    async with await asyncio.start_server(handle, "127.0.0.1", LISTEN) as server:
        await server.serve_forever()


asyncio.run(main())
